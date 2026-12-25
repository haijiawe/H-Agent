//! Shared token walker for the CLI subcommand parsers.
//!
//! `expert`, `market`, `plugin`, `subagent`, `mcp`, `skill` and `team` each need
//! the same rules: collect bare words as positionals, split `--name=value`,
//! borrow the next token for `--name value`, and report a missing value with
//! the subcommand's own prefix. The flag sets differ, but the token rules must
//! not. Keeping them here means a fix to `=` handling or a missing-value
//! message cannot land in one command and miss the others.

use std::io::Write;

use crate::EXIT_USAGE;

pub(crate) struct Flag {
    pub(crate) name: String,
    pub(crate) inline: Option<String>,
}

pub(crate) struct FlagParser<'a> {
    args: &'a [String],
    next: usize,
    positionals: Vec<String>,
    command: &'static str,
    stderr: &'a mut dyn Write,
}

impl<'a> FlagParser<'a> {
    pub(crate) fn new(
        args: &'a [String],
        command: &'static str,
        stderr: &'a mut dyn Write,
    ) -> Self {
        Self {
            args,
            next: 0,
            positionals: Vec::new(),
            command,
            stderr,
        }
    }

    /// Return the next flag, collecting bare words as positionals. The parser
    /// has already advanced past the flag token; [`value`](Self::value)
    /// consumes its argument when no `=` was present.
    pub(crate) fn next_flag(&mut self) -> std::result::Result<Option<Flag>, i32> {
        while self.next < self.args.len() {
            let arg = &self.args[self.next];
            self.next += 1;
            if !arg.starts_with('-') {
                self.positionals.push(arg.clone());
                continue;
            }
            let name = arg.trim_start_matches('-');
            let (name, inline) = match name.split_once('=') {
                Some((name, value)) => (name.to_string(), Some(value.to_string())),
                None => (name.to_string(), None),
            };
            return Ok(Some(Flag { name, inline }));
        }
        Ok(None)
    }

    pub(crate) fn value(&mut self, flag: &Flag) -> std::result::Result<String, i32> {
        if let Some(value) = &flag.inline {
            return Ok(value.clone());
        }
        match self.args.get(self.next) {
            Some(value) => {
                self.next += 1;
                Ok(value.clone())
            }
            None => {
                let _ = writeln!(
                    self.stderr,
                    "{}: --{} needs a value",
                    self.command, flag.name
                );
                Err(EXIT_USAGE)
            }
        }
    }

    /// Bare words collected while walking flags, in argument order.
    pub(crate) fn positionals(&self) -> &[String] {
        &self.positionals
    }

    /// Report a flag this subcommand does not know. The caller still owns the
    /// `Err(EXIT_USAGE)` because some commands finish cleanup first.
    pub(crate) fn unknown(&mut self, name: &str) {
        let _ = writeln!(self.stderr, "{}: unknown flag --{name}", self.command);
    }

    /// Write an arbitrary diagnostic while the parser still owns stderr.
    pub(crate) fn error(&mut self, message: &str) {
        let _ = writeln!(self.stderr, "{message}");
    }
}

/// Read a required non-empty flag value from `--name=value` or the next
/// token, reporting the same error shape for every command that uses
/// positional parsing instead of [`FlagParser`].
pub(crate) fn non_empty_value(
    command: &str,
    usage: &str,
    name: &str,
    inline: Option<&str>,
    args: &[String],
    index: &mut usize,
    stderr: &mut dyn Write,
) -> std::result::Result<String, i32> {
    if let Some(value) = inline {
        if value.is_empty() {
            let _ = writeln!(
                stderr,
                "{command}: --{name} needs a non-empty value\n\n{usage}"
            );
            return Err(EXIT_USAGE);
        }
        return Ok(value.to_string());
    }
    match args.get(*index) {
        Some(value) if !value.is_empty() => {
            *index += 1;
            Ok(value.clone())
        }
        Some(_) => {
            let _ = writeln!(
                stderr,
                "{command}: --{name} needs a non-empty value\n\n{usage}"
            );
            Err(EXIT_USAGE)
        }
        None => {
            let _ = writeln!(stderr, "{command}: --{name} needs a value\n\n{usage}");
            Err(EXIT_USAGE)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn positionals_are_skipped_and_inline_values_win() {
        let values = args(&["show", "--json", "--root=/one", "tail"]);
        let mut sink = Vec::new();
        let mut parser = FlagParser::new(&values, "h-agent expert", &mut sink);
        let json = parser.next_flag().expect("json").expect("flag");
        assert_eq!(json.name, "json");
        assert!(json.inline.is_none());
        let root = parser.next_flag().expect("root").expect("flag");
        assert_eq!(root.name, "root");
        assert_eq!(parser.value(&root).expect("inline root"), "/one");
        assert!(parser.next_flag().expect("end").is_none());
        assert_eq!(parser.positionals(), ["show", "tail"]);
    }

    #[test]
    fn a_missing_value_names_the_command_and_flag() {
        let values = args(&["--root"]);
        let mut sink = Vec::new();
        let mut parser = FlagParser::new(&values, "h-agent market", &mut sink);
        let root = parser.next_flag().expect("root").expect("flag");
        assert_eq!(parser.value(&root), Err(EXIT_USAGE));
        let text = String::from_utf8(sink).expect("utf8");
        assert_eq!(text, "h-agent market: --root needs a value\n");
    }
}
