//! `haijiawe skill`: the roster the scanner already reads, made visible.
//!
//! Skills are offered to the model, not to the operator: `haijiawe_skill::scan`
//! feeds the `skill` tool, and until now nothing on the command line showed what
//! that scan found. The result was that a `SKILL.md` with broken frontmatter was
//! silently absent — the model was offered less than the operator believed — and
//! nobody could tell which root a skill came from.
//!
//! This command therefore prints two things and never mixes them: the accepted
//! roster on stdout, and the scanner's own diagnostics on stderr, verbatim. The
//! diagnostics are not paraphrased because they are the only record of *why* a
//! skill is missing; the strings are the scanner's contract, and this module adds
//! a `haijiawe skill:` prefix and nothing else.
//!
//! Nothing here writes to disk. An empty or absent root is a successful listing
//! of nothing, which is why `run` never creates the directory it looked in: a
//! `haijiawe skill list` that mkdir'd would turn a typo into a permanent home for
//! future confusion.

use std::io::Write;
use std::path::{Path, PathBuf};

use haijiawe_skill::{Set as SkillSet, Skill};

use crate::one_line;

use haijiawe_server::control_route::{
    SkillDetail, SkillRootsUpdateRequest, SkillUpdateRequest, SkillsReport,
};

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

/// How much of a description the text listing shows. The JSON output carries the
/// whole string; this limit exists so one long description cannot push the root
/// off the line, because the root is the column an operator is looking for.
const MAX_DESCRIPTION: usize = 64;

pub const USAGE: &str = "usage: haijiawe skill <command> [flags]

Show the skills the model was actually offered. The same scanner the `skill` tool
uses runs here, so a SKILL.md with broken frontmatter is named on stderr instead
of disappearing from the roster.

commands:
  list                 every skill the scanner accepted, with the root it came from
  show <name>          print one skill's path and body
  disable <name>       rename its SKILL.md to SKILL.md.disabled (the scanner
                       then skips it; nothing is deleted)
  enable <name>        rename SKILL.md.disabled back to SKILL.md
  install --from <dir> copy one skill directory into the first writable root

flags:
  --json               machine-readable output
  --data-dir <dir>     data directory (default: the h home's configured dataDir)
  --root <dir>         skill root; may be repeated (default: the configured skill
                       roots, then <dataDir>/skills)
  --from <dir>         the skill directory to install (must contain SKILL.md)
  --as <name>          install under this name instead of the source directory
  --force              replace an existing installed directory
  -h, --help           this message

stdout: the listing or the skill. Skipped entries and warnings go to stderr,
verbatim, because those are the reason a skill is missing from the listing.

exit codes: 0 ok, 1 failure, 2 usage
";

const VALUE_FLAGS: &[&str] = &["data-dir", "root", "from", "as"];

#[derive(Debug, Default)]
struct Options {
    json: bool,
    data_dir: String,
    roots: Vec<String>,
    from: String,
    rename: String,
    force: bool,
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let reordered = crate::reorder_flags(args, VALUE_FLAGS);
    let Some(command) = crate::command_after_flags(&reordered, VALUE_FLAGS) else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    };
    let opt = match parse(&reordered, stderr) {
        Ok(opt) => opt,
        Err(code) => return code,
    };
    let roots = resolve_roots(&opt);

    // One scan over every root, not one scan per root: `scan` already handles
    // several roots as a single set, and that is what makes a duplicate name
    // across roots resolvable (the first root wins, the second is reported). Per
    // root scans would each accept the duplicate and print the same skill twice.
    let set = match haijiawe_skill::scan(&roots) {
        Ok(set) => set,
        // `scan` only fails on a broken internal invariant, but a CLI that
        // pretended otherwise would report an empty roster as an empty machine.
        Err(err) => {
            let _ = writeln!(stderr, "haijiawe skill: scan: {err}");
            return EXIT_FAILURE;
        }
    };
    diagnostics(&set, stderr);

    match command.as_str() {
        "list" => list(&set, &roots, opt.json, stdout, stderr),
        "show" => show(&set, &reordered, opt.json, stdout, stderr),
        "disable" => toggle(&set, &roots, &reordered, false, stdout, stderr),
        "enable" => toggle(&set, &roots, &reordered, true, stdout, stderr),
        "install" => install(&opt, &roots, stdout, stderr),
        other => {
            let _ = writeln!(
                stderr,
                "haijiawe skill: unknown command {other:?}\n\n{USAGE}"
            );
            EXIT_USAGE
        }
    }
}

/// The scanner's diagnostics, verbatim, with only the command name prefixed.
///
/// `skipped` is the important one: a missing description, an unclosed fence or an
/// invalid name lands there, and it is exactly the case an operator cannot see
/// any other way.
fn diagnostics(set: &SkillSet, stderr: &mut dyn Write) {
    for line in set.skipped.iter().chain(set.warnings.iter()) {
        let _ = writeln!(stderr, "haijiawe skill: {line}");
    }
}

fn parse(args: &[String], stderr: &mut dyn Write) -> std::result::Result<Options, i32> {
    let mut opt = Options::default();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        // Positionals belong to the dispatch arm: `haijiawe skill show <name>` passes
        // a bare word, and reading it as a flag produced "unknown flag --<name>"
        // for the most ordinary invocation.
        if !arg.starts_with('-') {
            i += 1;
            continue;
        }
        let name = arg.trim_start_matches('-');
        let (name, inline) = match name.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (name.to_string(), None),
        };
        let mut take = |index: &mut usize| -> std::result::Result<String, i32> {
            match inline.clone() {
                Some(value) => Ok(value),
                None => {
                    *index += 1;
                    match args.get(*index) {
                        Some(value) => Ok(value.clone()),
                        None => {
                            let _ = writeln!(stderr, "haijiawe skill: --{name} needs a value");
                            Err(EXIT_USAGE)
                        }
                    }
                }
            }
        };
        match name.as_str() {
            "json" if inline.is_none() => opt.json = true,
            "data-dir" => opt.data_dir = take(&mut i)?,
            "root" => opt.roots.push(take(&mut i)?),
            "from" => opt.from = take(&mut i)?,
            "as" => opt.rename = take(&mut i)?,
            "force" if inline.is_none() => opt.force = true,
            "" => {}
            other => {
                let _ = writeln!(stderr, "haijiawe skill: unknown flag --{other}");
                return Err(EXIT_USAGE);
            }
        }
        i += 1;
    }
    Ok(opt)
}

/// Explicit `--root`s win; otherwise the config's skill roots, then
/// `<dataDir>/skills` — the same default the turn uses, so `haijiawe skill list`
/// without flags lists exactly what the model was offered.
fn resolve_roots(opt: &Options) -> Vec<PathBuf> {
    if !opt.roots.is_empty() {
        return opt.roots.iter().map(PathBuf::from).collect();
    }
    let data_dir = if opt.data_dir.trim().is_empty() {
        crate::default_data_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        PathBuf::from(opt.data_dir.trim())
    };
    let cfg = haijiawe_config::default_path()
        .ok()
        .and_then(|path| haijiawe_config::Config::load(&path).ok())
        .unwrap_or_default();
    let configured: Vec<PathBuf> = cfg
        .skill_roots()
        .into_iter()
        .filter(|root| !root.trim().is_empty())
        .map(PathBuf::from)
        .collect();
    if !configured.is_empty() {
        return configured;
    }
    vec![data_dir.join("skills")]
}

fn list(
    set: &SkillSet,
    roots: &[PathBuf],
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    if json {
        let skills: Vec<serde_json::Value> = set
            .skills
            .iter()
            .map(|skill| {
                serde_json::json!({
                    "name": skill.name,
                    "description": skill.description,
                    "root": root_of(skill, roots),
                    "dir": skill.dir,
                    "path": skill.path,
                    "files": skill.files,
                })
            })
            .collect();
        let code = crate::write_json(
            stdout,
            stderr,
            "skill list",
            &serde_json::json!({
                "roots": roots.iter().map(|root| root_text(root)).collect::<Vec<_>>(),
                "skills": skills,
                "skipped": set.skipped,
                "warnings": set.warnings,
            }),
        );
        if code != EXIT_OK {
            return code;
        }
    } else if set.skills.is_empty() {
        // Success, and deliberately not a mkdir: an absent root is an empty
        // roster, not a reason to create a directory the operator did not ask for.
        let _ = writeln!(
            stdout,
            "no skills under {}",
            roots
                .iter()
                .map(|root| root.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    } else {
        let _ = writeln!(
            stdout,
            "{:<24} {:<width$} root",
            "skill",
            "description",
            width = MAX_DESCRIPTION
        );
        for skill in &set.skills {
            let _ = writeln!(
                stdout,
                "{:<24} {:<width$} {}",
                skill.name,
                truncated(&skill.description, MAX_DESCRIPTION),
                root_of(skill, roots),
                width = MAX_DESCRIPTION
            );
        }
    }
    // Fail closed on the one case that looks like success and is not: files were
    // there and none parsed, so the model was offered nothing while the operator
    // believes otherwise. An absent root stays `0`; an empty roster *with*
    // skipped entries is a failure, in both output modes, and the diagnostics
    // already on stderr say why.
    if set.skills.is_empty() && !set.skipped.is_empty() {
        let count = set.skipped.len();
        let entries = if count == 1 {
            "1 entry was skipped".to_string()
        } else {
            format!("{count} entries were skipped")
        };
        let _ = writeln!(
            stderr,
            "haijiawe skill: nothing parsed; {entries} (see above)"
        );
        return EXIT_FAILURE;
    }
    EXIT_OK
}

fn show(
    set: &SkillSet,
    args: &[String],
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let positionals: Vec<&str> = positional(args, "show");
    let Some(name) = positionals.first().copied() else {
        return usage(stderr, "show needs a skill name");
    };
    let Some(skill) = set.skills.iter().find(|skill| skill.name == name) else {
        let _ = writeln!(
            stderr,
            "haijiawe skill: no skill named {name:?}; known: {}",
            known(set)
        );
        return EXIT_FAILURE;
    };
    // Scanning never reads a body; only asking for one skill does.
    let loaded = match skill.load() {
        Ok(loaded) => loaded,
        // The message already carries the path, so it is printed as it comes.
        Err(err) => {
            let _ = writeln!(stderr, "haijiawe skill: {err}");
            return EXIT_FAILURE;
        }
    };
    if json {
        return crate::write_json(
            stdout,
            stderr,
            "skill show",
            &serde_json::json!({
                "name": skill.name,
                "description": skill.description,
                "dir": skill.dir,
                "path": skill.path,
                "files": skill.files,
                "body": loaded.body,
            }),
        );
    }
    let _ = writeln!(stdout, "skill: {}\npath:  {}\n", loaded.name, loaded.path);
    let _ = stdout.write_all(loaded.body.as_bytes());
    if !loaded.body.ends_with('\n') {
        let _ = stdout.write_all(b"\n");
    }
    EXIT_OK
}

fn positional<'a>(args: &'a [String], command: &str) -> Vec<&'a str> {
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
            if !name.contains('=') && VALUE_FLAGS.contains(&name) {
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

/// The root a skill came from.
///
/// The scanner does not record it, but it builds `dir` as `<root>/<name>`, so the
/// root is the prefix. Normalising both sides the same way the scanner does
/// (forward slashes) keeps this correct on Windows without touching the string
/// `Skill` reports.
fn root_of(skill: &Skill, roots: &[PathBuf]) -> String {
    for root in roots {
        let text = root_text(root);
        if text.is_empty() {
            continue;
        }
        if skill.dir == text || skill.dir.starts_with(&format!("{text}/")) {
            return text;
        }
    }
    // Unreachable through `scan`; reported as such rather than as a path that
    // would look like a real answer.
    "(unknown root)".to_string()
}

fn root_text(root: &Path) -> String {
    let text = root.to_string_lossy().into_owned();
    let text = if std::path::MAIN_SEPARATOR == '\\' {
        text.replace('\\', "/")
    } else {
        text
    };
    let trimmed = text.trim_end_matches('/');
    if trimmed.is_empty() && text.starts_with('/') {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

fn truncated(text: &str, max: usize) -> String {
    let text = one_line(text);
    if text.chars().count() <= max {
        return text;
    }
    let head: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", head.trim_end())
}

fn known(set: &SkillSet) -> String {
    let mut names: Vec<&str> = set.skills.iter().map(|skill| skill.name.as_str()).collect();
    names.sort_unstable();
    if names.is_empty() {
        return "none".to_string();
    }
    names.join(", ")
}

fn usage(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(stderr, "haijiawe skill: {message}\n\n{USAGE}");
    EXIT_USAGE
}

fn toggle(
    set: &SkillSet,
    roots: &[PathBuf],
    args: &[String],
    enable: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(name) = args.iter().find(|arg| !arg.starts_with('-')) else {
        return usage(
            stderr,
            if enable {
                "enable needs a skill name"
            } else {
                "disable needs a skill name"
            },
        );
    };
    // Positionals include the command itself; the name is the first bare word
    // after it. `args` is the reordered argv, so skip the command token.
    let Some(name) = args
        .iter()
        .skip_while(|arg| arg.as_str() != "disable" && arg.as_str() != "enable")
        .skip(1)
        .find(|arg| !arg.starts_with('-'))
        .or(Some(name))
    else {
        return EXIT_USAGE;
    };
    if enable {
        let found = match disabled_skill(roots, name) {
            Ok(path) => path,
            Err(message) => {
                let _ = writeln!(stderr, "haijiawe skill: {message}");
                return EXIT_FAILURE;
            }
        };
        let target = found.with_file_name("SKILL.md");
        if target.exists() {
            let _ = writeln!(
                stderr,
                "haijiawe skill: {} already has a SKILL.md; refusing to overwrite it",
                target.display()
            );
            return EXIT_FAILURE;
        }
        if let Err(error) = std::fs::rename(&found, &target) {
            let _ = writeln!(
                stderr,
                "haijiawe skill: rename {}: {error}",
                found.display()
            );
            return EXIT_FAILURE;
        }
        let _ = writeln!(stdout, "enabled {name} ({})", target.display());
        return EXIT_OK;
    }
    let Some(skill) = set.skills.iter().find(|skill| skill.name == *name) else {
        let _ = writeln!(
            stderr,
            "haijiawe skill: no enabled skill named {name:?} (known: {})",
            known(set)
        );
        return EXIT_FAILURE;
    };
    let source = PathBuf::from(&skill.path);
    let target = source.with_file_name("SKILL.md.disabled");
    if target.exists() {
        let _ = writeln!(
            stderr,
            "haijiawe skill: {} already exists; refusing to overwrite it",
            target.display()
        );
        return EXIT_FAILURE;
    }
    if let Err(error) = std::fs::rename(&source, &target) {
        let _ = writeln!(
            stderr,
            "haijiawe skill: rename {}: {error}",
            source.display()
        );
        return EXIT_FAILURE;
    }
    let _ = writeln!(stdout, "disabled {name} ({})", target.display());
    EXIT_OK
}

fn disabled_skill(roots: &[PathBuf], name: &str) -> std::result::Result<PathBuf, String> {
    for root in roots {
        let entries = match std::fs::read_dir(root) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.filter_map(std::result::Result::ok) {
            let path = entry.path().join("SKILL.md.disabled");
            if !path.is_file() {
                continue;
            }
            let title = frontmatter_name(&path)
                .unwrap_or_else(|| entry.file_name().to_string_lossy().into_owned());
            if title == name {
                return Ok(path);
            }
        }
    }
    Err(format!("no disabled skill named {name:?}"))
}

fn frontmatter_name(path: &Path) -> Option<String> {
    frontmatter_field(path, "name").filter(|value| !value.is_empty())
}

fn frontmatter_field(path: &Path, field: &str) -> Option<String> {
    let body = std::fs::read_to_string(path).ok()?;
    let mut lines = body.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let prefix = format!("{field}:");
    for line in lines {
        let line = line.trim();
        if line == "---" {
            break;
        }
        if let Some(value) = line.strip_prefix(&prefix) {
            let value = value.trim().trim_matches('"').trim_matches('\'');
            return Some(value.to_string());
        }
    }
    None
}

fn install(
    opt: &Options,
    roots: &[PathBuf],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    if opt.from.trim().is_empty() {
        return usage(stderr, "install needs --from <skill directory>");
    }
    let source = PathBuf::from(opt.from.trim());
    if !source.join("SKILL.md").is_file() {
        let _ = writeln!(
            stderr,
            "haijiawe skill: {} has no SKILL.md",
            source.display()
        );
        return EXIT_FAILURE;
    }
    let Some(root) = roots.first() else {
        let _ = writeln!(stderr, "haijiawe skill: no skill root is configured");
        return EXIT_FAILURE;
    };
    let directory = if opt.rename.trim().is_empty() {
        source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        opt.rename.trim().to_string()
    };
    if directory.is_empty()
        || directory == "."
        || directory == ".."
        || directory.contains('/')
        || directory.contains('\\')
    {
        let _ = writeln!(stderr, "haijiawe skill: invalid install name {directory:?}");
        return EXIT_FAILURE;
    }
    let destination = root.join(&directory);
    if destination.exists() {
        if !opt.force {
            let _ = writeln!(
                stderr,
                "haijiawe skill: {} already exists (use --force to replace it)",
                destination.display()
            );
            return EXIT_FAILURE;
        }
        if let Err(error) = std::fs::remove_dir_all(&destination) {
            let _ = writeln!(
                stderr,
                "haijiawe skill: remove {}: {error}",
                destination.display()
            );
            return EXIT_FAILURE;
        }
    }
    if let Err(error) = copy_tree(&source, &destination) {
        let _ = writeln!(stderr, "haijiawe skill: install: {error}");
        let _ = std::fs::remove_dir_all(&destination);
        return EXIT_FAILURE;
    }
    // Installed means the same scanner that feeds the model accepts it. A copy
    // that lands on disk but is skipped for broken frontmatter is not installed.
    match haijiawe_skill::scan(std::slice::from_ref(root)) {
        Ok(set)
            if set
                .skills
                .iter()
                .any(|skill| Path::new(&skill.dir).ends_with(&directory)) =>
        {
            let _ = writeln!(stdout, "installed {directory} into {}", root.display());
            EXIT_OK
        }
        Ok(set) => {
            let _ = std::fs::remove_dir_all(&destination);
            let _ = writeln!(
                stderr,
                "haijiawe skill: the copied skill was rejected by the scanner: {}",
                set.skipped.join("; ")
            );
            EXIT_FAILURE
        }
        Err(error) => {
            let _ = std::fs::remove_dir_all(&destination);
            let _ = writeln!(stderr, "haijiawe skill: scan after install: {error}");
            EXIT_FAILURE
        }
    }
}

fn copy_tree(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = destination.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// The settings page's skill list: accepted skills plus disabled ones.
pub fn catalog() -> std::result::Result<haijiawe_server::control_route::SkillsReport, String> {
    let opt = Options::default();
    let roots = resolve_roots(&opt);
    let set = haijiawe_skill::scan(&roots).map_err(|error| error.to_string())?;
    let mut skills: Vec<haijiawe_server::control_route::SkillEntry> = set
        .skills
        .iter()
        .map(|skill| haijiawe_server::control_route::SkillEntry {
            name: skill.name.clone(),
            description: skill.description.clone(),
            root: root_of(skill, &roots),
            dir: skill.dir.clone(),
            path: skill.path.clone(),
            enabled: true,
        })
        .collect();
    for root in &roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.filter_map(std::result::Result::ok) {
            let path = entry.path().join("SKILL.md.disabled");
            if !path.is_file() {
                continue;
            }
            let name = frontmatter_name(&path)
                .unwrap_or_else(|| entry.file_name().to_string_lossy().into_owned());
            if skills.iter().any(|skill| skill.name == name) {
                continue;
            }
            skills.push(haijiawe_server::control_route::SkillEntry {
                name,
                description: frontmatter_field(&path, "description").unwrap_or_default(),
                root: root.to_string_lossy().into_owned(),
                dir: entry.path().to_string_lossy().into_owned(),
                path: path.to_string_lossy().into_owned(),
                enabled: false,
            });
        }
    }
    Ok(haijiawe_server::control_route::SkillsReport {
        roots: roots
            .iter()
            .map(|root| root.to_string_lossy().into_owned())
            .collect(),
        skills,
        warnings: set.warnings.clone(),
        skipped: set.skipped.clone(),
    })
}

/// The CLI half of the settings-page switch. It reuses the same rename the
/// command uses, so the panel and the command cannot disagree.
pub fn set_enabled(
    name: &str,
    enabled: bool,
) -> std::result::Result<haijiawe_server::control_route::MutationReply, String> {
    let opt = Options::default();
    let roots = resolve_roots(&opt);
    let set = haijiawe_skill::scan(&roots).map_err(|error| error.to_string())?;
    let command = if enabled { "enable" } else { "disable" };
    let args = vec![command.to_string(), name.to_string()];
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = toggle(&set, &roots, &args, enabled, &mut out, &mut err);
    if code != EXIT_OK {
        return Err(String::from_utf8_lossy(&err).trim().to_string());
    }
    Ok(haijiawe_server::control_route::MutationReply {
        name: name.to_string(),
        enabled,
        message: String::from_utf8_lossy(&out).trim().to_string(),
    })
}

/// Load one skill's body for the inline editor. The list response stays small;
/// only the skill the operator opens reads its file.
pub fn detail(name: &str) -> std::result::Result<SkillDetail, String> {
    let report = catalog()?;
    let entry = report
        .skills
        .iter()
        .find(|skill| skill.name == name)
        .ok_or_else(|| format!("no skill named {name:?}"))?;
    let path = PathBuf::from(&entry.path);
    let data = std::fs::read_to_string(&path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    Ok(SkillDetail {
        name: entry.name.clone(),
        description: entry.description.clone(),
        body: body_of(&data),
        root: entry.root.clone(),
        dir: entry.dir.clone(),
        path: entry.path.clone(),
        enabled: entry.enabled,
        advanced: advanced_of(&data),
    })
}

/// Replace the scan roots. Empty means "use `<dataDir>/skills`"; only absolute
/// paths and `~` paths are accepted, because a relative root would change meaning
/// with the process working directory.
pub fn set_roots(request: &SkillRootsUpdateRequest) -> std::result::Result<SkillsReport, String> {
    let mut roots = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for raw in &request.roots {
        let root = raw.trim();
        if root.is_empty() {
            return Err("skill roots must not contain an empty entry".to_string());
        }
        if !(Path::new(root).is_absolute()
            || root == "~"
            || root.starts_with("~/")
            || root.starts_with("~\\"))
        {
            return Err(format!(
                "skill root {root:?} must be an absolute path or start with ~"
            ));
        }
        if root.chars().any(|ch| (ch as u32) < 0x20 || ch == '\u{7f}') {
            return Err(format!("skill root {root:?} contains a control character"));
        }
        let key = root.replace('\\', "/").to_lowercase();
        if !seen.insert(key) {
            return Err(format!("skill root {root:?} is listed more than once"));
        }
        roots.push(root.to_string());
    }

    crate::configio::patch_root(|raw| {
        let object = raw
            .as_object_mut()
            .ok_or_else(|| "config.json is not an object".to_string())?;
        let skills = object
            .entry("skills".to_string())
            .or_insert_with(|| serde_json::json!({}));
        let skills = skills
            .as_object_mut()
            .ok_or_else(|| "config.json: skills is not an object".to_string())?;
        let mut empty = false;
        if roots.is_empty() {
            skills.remove("roots");
            empty = skills.is_empty();
        } else {
            skills.insert("roots".to_string(), serde_json::json!(roots));
        }
        if empty {
            object.remove("skills");
        }
        Ok(())
    })?;
    catalog()
}

/// Create a new skill from the settings panel. The directory name is the skill
/// identity, so the caller cannot create `foo` inside an unconfigured path or
/// reuse an existing directory.
pub fn create(
    request: &haijiawe_server::control_route::SkillCreateRequest,
) -> std::result::Result<haijiawe_server::control_route::MutationReply, String> {
    let name = request.name.trim();
    validate_new_name(name)?;
    let description = request
        .description
        .replace(['\r', '\n'], " ")
        .trim()
        .to_string();
    if description.is_empty() {
        return Err("a skill needs a non-empty description".to_string());
    }
    let roots = resolve_roots(&Options::default());
    if roots.is_empty() {
        return Err("there is no configured skill root".to_string());
    }
    let requested_root = request.root.trim();
    let root = if requested_root.is_empty() {
        roots[0].clone()
    } else {
        roots
            .iter()
            .find(|root| root.to_string_lossy() == requested_root)
            .cloned()
            .ok_or_else(|| {
                format!(
                    "skill root {requested_root:?} is not configured; refresh the skill list first"
                )
            })?
    };
    let dir = root.join(name);
    if dir.exists() {
        return Err(format!(
            "a skill directory named {name:?} already exists at {}",
            dir.display()
        ));
    }
    std::fs::create_dir_all(&dir).map_err(|error| format!("create {}: {error}", dir.display()))?;

    let body = normalize_body(&request.body);
    let default_body = format!("# {name}\n\nDescribe the workflow this skill teaches.\n");
    let body = if body.is_empty() { default_body } else { body };
    let markdown = format!(
        "---\nname: {name}\ndescription: {}\n---\n\n{}\n",
        yaml_scalar(&description),
        body
    );
    let path = dir.join("SKILL.md");
    if let Err(error) = atomic_write(&path, markdown.as_bytes()) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(error);
    }

    let report = catalog()?;
    if !report
        .skills
        .iter()
        .any(|skill| skill.name == name && skill.enabled)
    {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!(
            "the scanner did not accept the new skill {name:?}; the directory was removed"
        ));
    }
    Ok(haijiawe_server::control_route::MutationReply {
        name: name.to_string(),
        enabled: true,
        message: format!("created {name} at {}", dir.display()),
    })
}

/// Delete one skill directory, but only after proving it is a real descendant
/// of the root the scanner reported. This deliberately refuses to delete a root
/// itself or a path reached through a symlink outside the root.
pub fn delete(
    name: &str,
) -> std::result::Result<haijiawe_server::control_route::MutationReply, String> {
    let report = catalog()?;
    let entry = report
        .skills
        .iter()
        .find(|skill| skill.name == name)
        .ok_or_else(|| format!("no skill named {name:?}"))?;
    let root = std::fs::canonicalize(&entry.root)
        .map_err(|error| format!("resolve {}: {error}", entry.root))?;
    let dir = std::fs::canonicalize(&entry.dir)
        .map_err(|error| format!("resolve {}: {error}", entry.dir))?;
    if dir == root || !dir.starts_with(&root) {
        return Err(format!(
            "refusing to delete {}: it is not a child of skill root {}",
            dir.display(),
            root.display()
        ));
    }
    std::fs::remove_dir_all(&dir).map_err(|error| format!("delete {}: {error}", dir.display()))?;
    Ok(haijiawe_server::control_route::MutationReply {
        name: name.to_string(),
        enabled: false,
        message: format!("deleted {} from {}", name, dir.display()),
    })
}

/// Open the exact file or directory the scanner found. The caller never sends a
/// path, so a forged name cannot make the desktop shell open an arbitrary file.
pub fn open(
    name: &str,
    target: &str,
) -> std::result::Result<haijiawe_server::control_route::SkillOpenReply, String> {
    let report = catalog()?;
    let entry = report
        .skills
        .iter()
        .find(|skill| skill.name == name)
        .ok_or_else(|| format!("no skill named {name:?}"))?;
    let target = target.trim().to_ascii_lowercase();
    if target != "file" && target != "folder" {
        return Err("skill open target must be `file` or `folder`".to_string());
    }
    let path = if target == "file" {
        PathBuf::from(&entry.path)
    } else {
        PathBuf::from(&entry.dir)
    };
    if !path.exists() {
        return Err(format!("{} does not exist", path.display()));
    }
    // The scanner found this path, but resolve it before handing it to the
    // desktop shell: a skill directory reached through a symlink must not open
    // an arbitrary target outside the configured root.
    let root = std::fs::canonicalize(&entry.root)
        .map_err(|error| format!("resolve {}: {error}", entry.root))?;
    let resolved = std::fs::canonicalize(&path)
        .map_err(|error| format!("resolve {}: {error}", path.display()))?;
    if resolved != root && !resolved.starts_with(&root) {
        return Err(format!(
            "refusing to open {}: it is not inside skill root {}",
            resolved.display(),
            root.display()
        ));
    }
    open_in_shell(&resolved, target == "file")?;
    Ok(haijiawe_server::control_route::SkillOpenReply {
        name: name.to_string(),
        target,
        path: resolved.to_string_lossy().into_owned(),
        opened: true,
        message: "opened in the desktop shell".to_string(),
    })
}

fn open_in_shell(path: &Path, select_file: bool) -> std::result::Result<(), String> {
    #[cfg(windows)]
    {
        let mut command = std::process::Command::new("explorer.exe");
        if select_file {
            command.arg(format!("/select,{}", path.display()));
        } else {
            command.arg(path);
        }
        command
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("open {}: {error}", path.display()))
    }
    #[cfg(target_os = "macos")]
    {
        let mut command = std::process::Command::new("open");
        if select_file {
            command.arg("-R");
        }
        command
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("open {}: {error}", path.display()))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = select_file;
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("open {}: {error}", path.display()))
    }
}

/// Save description, body and optionally the name of one skill. A name change is
/// a directory move plus a frontmatter rewrite, done atomically enough that a
/// failure restores the original file and directory.
pub fn update(
    name: &str,
    request: &SkillUpdateRequest,
) -> std::result::Result<haijiawe_server::control_route::MutationReply, String> {
    let description = request
        .description
        .replace(['\r', '\n'], " ")
        .trim()
        .to_string();
    if description.is_empty() {
        return Err("a skill needs a non-empty description".to_string());
    }
    let report = catalog()?;
    let entry = report
        .skills
        .iter()
        .find(|skill| skill.name == name)
        .ok_or_else(|| format!("no skill named {name:?}"))?;
    let old_path = PathBuf::from(&entry.path);
    let original = std::fs::read_to_string(&old_path)
        .map_err(|error| format!("read {}: {error}", old_path.display()))?;
    let body = request
        .body
        .as_deref()
        .map(normalize_body)
        .unwrap_or_else(|| body_of(&original));

    let requested = request.new_name.trim();
    let final_name = if requested.is_empty() || requested == entry.name {
        entry.name.clone()
    } else {
        validate_new_name(requested)?;
        requested.to_string()
    };
    let old_dir = PathBuf::from(&entry.dir);
    let new_dir = old_dir.with_file_name(&final_name);
    let moving = final_name != entry.name && new_dir != old_dir;
    if moving && new_dir.exists() {
        return Err(format!(
            "a skill directory named {final_name:?} already exists at {}",
            new_dir.display()
        ));
    }

    let next = rewrite_skill(
        &original,
        &description,
        &body,
        &final_name,
        request.advanced.as_ref(),
    )?;
    atomic_write(&old_path, next.as_bytes())?;
    if moving {
        if let Err(error) = std::fs::rename(&old_dir, &new_dir) {
            let _ = atomic_write(&old_path, original.as_bytes());
            return Err(format!(
                "rename {} to {}: {error}; the original file was restored",
                old_dir.display(),
                new_dir.display()
            ));
        }
    }

    let path = if moving {
        new_dir.join(old_path.file_name().unwrap_or_default())
    } else {
        old_path.clone()
    };
    let verified = verify_update(
        entry,
        &final_name,
        &description,
        &body,
        &path,
        request.advanced.as_ref(),
    );
    if let Err(message) = verified {
        if moving {
            let _ = std::fs::rename(&new_dir, &old_dir);
        }
        let _ = atomic_write(&old_path, original.as_bytes());
        return Err(format!("{message}; the original skill was restored"));
    }

    let action = if moving {
        format!("renamed {name} to {final_name} and updated its content")
    } else {
        format!("updated {final_name}")
    };
    Ok(haijiawe_server::control_route::MutationReply {
        name: final_name,
        enabled: entry.enabled,
        message: action,
    })
}

fn verify_update(
    before: &haijiawe_server::control_route::SkillEntry,
    name: &str,
    description: &str,
    body: &str,
    path: &Path,
    advanced: Option<&haijiawe_server::control_route::SkillAdvanced>,
) -> std::result::Result<(), String> {
    let after = catalog()?;
    let found = after
        .skills
        .iter()
        .find(|skill| skill.name == name && skill.enabled == before.enabled)
        .ok_or_else(|| {
            format!(
                "the scanner no longer accepts {name:?}; check the frontmatter and the directory name"
            )
        })?;
    if found.description != description {
        return Err(format!(
            "the scanner read back a different description for {name:?}"
        ));
    }
    let data = std::fs::read_to_string(path)
        .map_err(|error| format!("read back {}: {error}", path.display()))?;
    if body_of(&data).trim_end_matches('\n') != body.trim_end_matches('\n') {
        return Err(format!(
            "the body written to {} did not round-trip",
            path.display()
        ));
    }
    if let Some(want) = advanced {
        let got = advanced_of(&data);
        if &got != want {
            return Err(format!(
                "the advanced frontmatter written to {} did not round-trip",
                path.display()
            ));
        }
    }
    Ok(())
}

fn normalize_body(body: &str) -> String {
    body.replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim_start_matches('\n')
        .trim_end_matches('\n')
        .to_string()
}

fn body_of(data: &str) -> String {
    let normalized = data
        .strip_prefix('\u{feff}')
        .unwrap_or(data)
        .replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    if lines.first().map(|line| line.trim()) != Some("---") {
        return normalized;
    }
    let Some(close) = lines
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, line)| line.trim() == "---")
        .map(|(index, _)| index)
    else {
        return normalized;
    };
    lines[(close + 1)..]
        .join("\n")
        .trim_start_matches('\n')
        .to_string()
}

fn validate_new_name(name: &str) -> std::result::Result<(), String> {
    if name.len() > 64 {
        return Err("a skill name is limited to 64 characters".to_string());
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Err("a skill name cannot start or end with a hyphen".to_string());
    }
    if !name
        .chars()
        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
    {
        return Err(
            "a skill name uses lowercase letters, digits and hyphens only; the directory is renamed to match"
                .to_string(),
        );
    }
    Ok(())
}

/// Read the common optional frontmatter fields without turning the whole YAML
/// document into a typed model. Unknown keys stay untouched on disk; this
/// helper only needs to round-trip the fields the editor exposes.
fn advanced_of(data: &str) -> haijiawe_server::control_route::SkillAdvanced {
    use haijiawe_server::control_route::SkillAdvanced;
    SkillAdvanced {
        argument_hint: scalar_field(data, "argument-hint").unwrap_or_default(),
        user_invocable: bool_field(data, "user-invocable"),
        disable_model_invocation: bool_field(data, "disable-model-invocation"),
        context: scalar_field(data, "context").unwrap_or_default(),
        paths: list_field(data, "paths"),
        allowed_tools: scalar_field(data, "allowed-tools").unwrap_or_default(),
        license: scalar_field(data, "license").unwrap_or_default(),
        compatibility: scalar_field(data, "compatibility").unwrap_or_default(),
    }
}

fn frontmatter_lines(data: &str) -> Option<Vec<String>> {
    let normalized = data
        .strip_prefix('\u{feff}')
        .unwrap_or(data)
        .replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    if lines.first().map(|line| line.trim()) != Some("---") {
        return None;
    }
    let close = lines
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, line)| line.trim() == "---")
        .map(|(index, _)| index)?;
    Some(
        lines[1..close]
            .iter()
            .map(|line| (*line).to_string())
            .collect(),
    )
}

fn top_level_key(line: &str) -> Option<&str> {
    if line.starts_with(' ') || line.starts_with('\t') {
        return None;
    }
    let key = line.split_once(':')?.0.trim();
    if key.is_empty() {
        None
    } else {
        Some(key)
    }
}

fn scalar_field(data: &str, key: &str) -> Option<String> {
    let lines = frontmatter_lines(data)?;
    for (index, line) in lines.iter().enumerate() {
        if top_level_key(line) != Some(key) {
            continue;
        }
        let value = line
            .split_once(':')
            .map(|(_, value)| value.trim())
            .unwrap_or("");
        if value.is_empty() || value.starts_with('|') || value.starts_with('>') {
            let mut block = Vec::new();
            for next in lines.iter().skip(index + 1) {
                if top_level_key(next).is_some() {
                    break;
                }
                if !next.trim().is_empty() {
                    block.push(next.trim().to_string());
                }
            }
            if value.starts_with('|') || value.starts_with('>') {
                return Some(block.join(" "));
            }
            return None;
        }
        return Some(unquote_scalar(value));
    }
    None
}

fn bool_field(data: &str, key: &str) -> Option<bool> {
    let value = scalar_field(data, key)?;
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" => Some(true),
        "false" | "no" | "0" => Some(false),
        _ => None,
    }
}

fn list_field(data: &str, key: &str) -> Vec<String> {
    let Some(lines) = frontmatter_lines(data) else {
        return Vec::new();
    };
    for (index, line) in lines.iter().enumerate() {
        if top_level_key(line) != Some(key) {
            continue;
        }
        let value = line
            .split_once(':')
            .map(|(_, value)| value.trim())
            .unwrap_or("");
        if value.starts_with('[') && value.ends_with(']') {
            return value[1..value.len() - 1]
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(unquote_scalar)
                .collect();
        }
        let mut out = Vec::new();
        for next in lines.iter().skip(index + 1) {
            if top_level_key(next).is_some() {
                break;
            }
            let item = next.trim();
            if let Some(value) = item.strip_prefix('-') {
                let value = value.trim();
                if !value.is_empty() {
                    out.push(unquote_scalar(value));
                }
            }
        }
        return out;
    }
    Vec::new()
}

fn unquote_scalar(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        if let Ok(parsed) = serde_json::from_str::<String>(value) {
            return parsed;
        }
    }
    if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
        return value[1..value.len() - 1].replace("''", "'");
    }
    value.split(" #").next().unwrap_or(value).trim().to_string()
}

fn yaml_scalar(value: &str) -> String {
    let value = value.replace(['\r', '\n'], " ");
    let plain = !value.is_empty()
        && !value.starts_with([
            '-', '?', ':', '#', '&', '*', '!', '|', '>', '%', '@', '`', '[',
        ])
        && !value.contains(": ")
        && !value.contains(" #")
        && !value.ends_with(':');
    if plain {
        value
    } else {
        serde_json::to_string(&value).unwrap_or_else(|_| "\"\"".to_string())
    }
}

fn advanced_fields(advanced: &haijiawe_server::control_route::SkillAdvanced) -> Vec<String> {
    let mut fields = Vec::new();
    if !advanced.argument_hint.trim().is_empty() {
        fields.push(format!(
            "argument-hint: {}",
            yaml_scalar(advanced.argument_hint.trim())
        ));
    }
    if let Some(value) = advanced.user_invocable {
        fields.push(format!("user-invocable: {value}"));
    }
    if let Some(value) = advanced.disable_model_invocation {
        fields.push(format!("disable-model-invocation: {value}"));
    }
    if !advanced.context.trim().is_empty() {
        fields.push(format!("context: {}", yaml_scalar(advanced.context.trim())));
    }
    if !advanced.paths.is_empty() {
        let paths: Vec<String> = advanced
            .paths
            .iter()
            .map(|path| path.trim())
            .filter(|path| !path.is_empty())
            .map(yaml_scalar)
            .collect();
        if !paths.is_empty() {
            fields.push(format!("paths: [{}]", paths.join(", ")));
        }
    }
    if !advanced.allowed_tools.trim().is_empty() {
        fields.push(format!(
            "allowed-tools: {}",
            yaml_scalar(advanced.allowed_tools.trim())
        ));
    }
    if !advanced.license.trim().is_empty() {
        fields.push(format!("license: {}", yaml_scalar(advanced.license.trim())));
    }
    if !advanced.compatibility.trim().is_empty() {
        fields.push(format!(
            "compatibility: {}",
            yaml_scalar(advanced.compatibility.trim())
        ));
    }
    fields
}

fn is_managed_key(key: &str) -> bool {
    matches!(key, "name" | "description")
}

fn is_advanced_key(key: &str) -> bool {
    matches!(
        key,
        "argument-hint"
            | "user-invocable"
            | "disable-model-invocation"
            | "context"
            | "paths"
            | "allowed-tools"
            | "license"
            | "compatibility"
    )
}

/// Rebuild `SKILL.md` with the edited name, description and body. Unknown scalar
/// fields, comments and the original newline style are preserved; the body is
/// everything after the closing fence.
fn rewrite_skill(
    data: &str,
    description: &str,
    body: &str,
    name: &str,
    advanced: Option<&haijiawe_server::control_route::SkillAdvanced>,
) -> std::result::Result<String, String> {
    let crlf = data.contains("\r\n");
    let (bom, rest) = match data.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", data),
    };
    let normalized = rest.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let body = normalize_body(body);
    let fence = lines
        .first()
        .map(|line| line.trim() == "---")
        .unwrap_or(false);
    let mut fields = vec![
        format!("name: {name}"),
        format!("description: {}", yaml_scalar(description)),
    ];
    if let Some(advanced) = advanced {
        fields.extend(advanced_fields(advanced));
    }
    if !fence {
        let rebuilt = format!("---\n{}\n---{}", fields.join("\n"), body_block(&body));
        return Ok(prefix_eol(bom, rebuilt, crlf));
    }
    let close = lines
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, line)| line.trim() == "---")
        .map(|(index, _)| index)
        .ok_or_else(|| "frontmatter is not closed by a second --- line".to_string())?;

    let mut kept: Vec<String> = Vec::new();
    let mut skipping_continuation = false;
    for line in &lines[1..close] {
        if skipping_continuation {
            if line.starts_with(' ') || line.starts_with('\t') || line.trim().is_empty() {
                continue;
            }
            skipping_continuation = false;
        }
        let trimmed = line.trim_start();
        let managed = top_level_key(line)
            .map(|key| is_managed_key(key) || (advanced.is_some() && is_advanced_key(key)))
            .unwrap_or(false);
        if managed {
            skipping_continuation = true;
            if trimmed.starts_with("name:") || trimmed.starts_with("description:") {
                continue;
            }
            continue;
        }
        kept.push(line.to_string());
    }
    // Put name and description first, then the optional fields, then every key
    // this editor does not own. The order is stable for the common case even
    // though comments attached to a removed key cannot be reconstructed.
    let mut rebuilt_fields = vec![
        format!("name: {name}"),
        format!("description: {}", yaml_scalar(description)),
    ];
    if let Some(advanced) = advanced {
        rebuilt_fields.extend(advanced_fields(advanced));
    }
    rebuilt_fields.extend(kept);
    let rebuilt = format!(
        "---\n{}\n---{}",
        rebuilt_fields.join("\n"),
        body_block(&body)
    );
    Ok(prefix_eol(bom, rebuilt, crlf))
}

fn body_block(body: &str) -> String {
    if body.is_empty() {
        "\n".to_string()
    } else {
        format!("\n\n{body}\n")
    }
}

fn prefix_eol(bom: &str, text: String, crlf: bool) -> String {
    let text = if crlf {
        text.replace('\n', "\r\n")
    } else {
        text
    };
    format!("{bom}{text}")
}

fn atomic_write(path: &Path, bytes: &[u8]) -> std::result::Result<(), String> {
    let temp = path.with_file_name(format!(
        "{}.{}.tmp",
        path.file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default(),
        std::process::id()
    ));
    std::fs::write(&temp, bytes).map_err(|error| format!("write {}: {error}", temp.display()))?;
    std::fs::rename(&temp, path).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        format!("replace {}: {error}", path.display())
    })
}

pub fn install_dir(
    from: &str,
    rename: &str,
    force: bool,
) -> std::result::Result<haijiawe_server::control_route::MutationReply, String> {
    let target = if rename.trim().is_empty() {
        Path::new(from)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        rename.to_string()
    };
    let opt = Options {
        from: from.to_string(),
        rename: target.clone(),
        force,
        ..Options::default()
    };
    let roots = resolve_roots(&opt);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = install(&opt, &roots, &mut out, &mut err);
    if code != EXIT_OK {
        return Err(String::from_utf8_lossy(&err).trim().to_string());
    }
    Ok(haijiawe_server::control_route::MutationReply {
        name: target,
        enabled: true,
        message: String::from_utf8_lossy(&out).trim().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn run_bytes(items: &[&str]) -> (i32, String, String) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args(items), &mut out, &mut err);
        (
            code,
            String::from_utf8_lossy(&out).into_owned(),
            String::from_utf8_lossy(&err).into_owned(),
        )
    }

    /// A temporary skill root. Removed on drop, unlike the shared temp paths the
    /// expert tests use, because these cases write files.
    struct TempRoot {
        path: PathBuf,
    }

    impl TempRoot {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "haijiawe-skill-cmd-{tag}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("create temp root");
            Self { path }
        }

        fn write(&self, relative: &str, text: &str) {
            let path = self.path.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create parent");
            }
            std::fs::write(path, text).expect("write file");
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn skill_file(name: &str, description: &str, body: &str) -> String {
        format!("---\nname: {name}\ndescription: {description}\n---\n{body}")
    }

    #[test]
    fn the_usage_names_every_command() {
        for command in ["list", "show"] {
            assert!(USAGE.contains(command), "usage must name {command}");
        }
    }

    #[test]
    fn an_unknown_command_is_a_usage_error() {
        let (code, _, err) = run_bytes(&["nope"]);
        assert_eq!(code, EXIT_USAGE);
        assert!(err.contains("unknown command"), "stderr: {err}");
    }

    #[test]
    fn a_skill_name_is_not_a_flag() {
        let mut err = Vec::new();
        let outcome = parse(&args(&["show", "office"]), &mut err);
        assert!(outcome.is_ok(), "stderr: {}", String::from_utf8_lossy(&err));
    }

    #[test]
    fn an_explicit_root_that_does_not_exist_lists_nothing_and_creates_nothing() {
        let absent = std::env::temp_dir().join(format!(
            "haijiawe-skill-cmd-absent-{}-{}",
            std::process::id(),
            "root"
        ));
        let _ = std::fs::remove_dir_all(&absent);
        let root = absent.to_string_lossy().into_owned();
        let (code, out, _) = run_bytes(&["list", "--root", &root]);
        assert_eq!(code, EXIT_OK);
        assert!(out.contains("no skills under"), "stdout: {out}");
        assert!(
            !absent.exists(),
            "a listing must not create the root it looked in"
        );
    }

    #[test]
    fn a_broken_frontmatter_is_reported_with_the_scanners_own_message() {
        let root = TempRoot::new("broken");
        root.write(
            "bad/SKILL.md",
            "---\nname: bad\ndescription: Broken\nno closing fence\n",
        );
        let (code, out, err) = run_bytes(&["list", "--root", &root.path.to_string_lossy()]);
        // Nothing parsed while a directory was there: the model was offered an
        // empty roster, so the listing that "succeeded" is a failure.
        assert_eq!(code, EXIT_FAILURE, "stderr: {err}");
        assert!(out.contains("no skills under"), "stdout: {out}");
        // The scanner normalises paths to forward slashes, so the expectation
        // is built with the same helper rather than with `display()`, which on
        // Windows would produce a backslash the scanner never prints.
        let expected = format!(
            "{}: frontmatter is not closed by a second --- line",
            root_text(&root.path.join("bad"))
        );
        assert!(err.contains(&expected), "stderr: {err}");
        assert!(err.starts_with("haijiawe skill: "), "stderr: {err}");
        assert!(err.contains("nothing parsed"), "stderr: {err}");
    }

    #[test]
    fn a_mixed_roster_lists_the_good_skill_and_only_warns_about_the_broken_one() {
        let root = TempRoot::new("mixed");
        root.write(
            "office/SKILL.md",
            &skill_file("office", "Documents", "body\n"),
        );
        root.write(
            "bad/SKILL.md",
            "---\nname: bad\ndescription: Broken\nno closing fence\n",
        );
        let root_path = root.path.to_string_lossy().into_owned();
        let (code, out, err) = run_bytes(&["list", "--root", &root_path]);
        // One skill parsed, so the listing did what it says and the broken
        // sibling is a diagnostic rather than a failure.
        assert_eq!(code, EXIT_OK, "stderr: {err}");
        assert!(out.contains("office"), "stdout: {out}");
        assert!(!out.contains("bad"), "stdout: {out}");
        assert!(err.contains("frontmatter is not closed"), "stderr: {err}");
        assert!(!err.contains("nothing parsed"), "stderr: {err}");
    }

    #[test]
    fn list_shows_the_name_the_description_and_the_root() {
        let root = TempRoot::new("list");
        root.write(
            "office/SKILL.md",
            &skill_file("office", "Create and read documents", "body\n"),
        );
        let root_text = root.path.to_string_lossy().into_owned();
        let (code, out, err) = run_bytes(&["list", "--root", &root_text]);
        assert_eq!(code, EXIT_OK, "stderr: {err}");
        assert!(out.contains("skill"), "stdout: {out}");
        assert!(out.contains("office"), "stdout: {out}");
        assert!(out.contains("Create and read documents"), "stdout: {out}");
        assert!(
            out.contains(&root_text) || out.contains(&root_text.replace('\\', "/")),
            "stdout must name the root: {out}"
        );
    }

    #[test]
    fn a_long_description_is_truncated_in_text_but_not_in_json() {
        let root = TempRoot::new("long");
        let long = "d".repeat(MAX_DESCRIPTION * 2);
        root.write("long/SKILL.md", &skill_file("long", &long, "body\n"));
        let root_text = root.path.to_string_lossy().into_owned();
        let (code, out, _) = run_bytes(&["list", "--root", &root_text]);
        assert_eq!(code, EXIT_OK);
        assert!(out.contains('…'), "text listing must truncate: {out}");
        let (code, out, _) = run_bytes(&["list", "--json", "--root", &root_text]);
        assert_eq!(code, EXIT_OK);
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("json");
        assert_eq!(
            parsed["skills"][0]["description"],
            serde_json::Value::String(long)
        );
    }

    #[test]
    fn rewrite_description_keeps_the_body_and_the_line_endings() {
        let original = "---\r\nname: office\r\ndescription: old\r\n---\r\n# Body\r\nkeep me\r\n";
        let next = rewrite_skill(original, "new words", "# Body\nkeep me", "office", None)
            .expect("rewrite");
        assert!(next.contains("description: new words"));
        assert!(next.contains("# Body\r\nkeep me\r\n"), "{next:?}");
        assert!(
            !next.replace("\r\n", "").contains('\n'),
            "CRLF must stay CRLF: {next:?}"
        );
    }

    #[test]
    fn rewrite_description_replaces_a_folded_value() {
        let original = "---\nname: office\ndescription: old\n  still old\n---\nbody\n";
        let next = rewrite_skill(original, "new", "body", "office", None).expect("rewrite");
        assert!(next.contains("description: new\n"));
        assert!(!next.contains("still old"), "{next:?}");
        assert!(next.ends_with("---\n\nbody\n"));
    }

    #[test]
    fn rewrite_description_adds_frontmatter_and_keeps_the_bom() {
        let original = "\u{feff}# No frontmatter\nbody\n";
        let next = rewrite_skill(original, "new", "# No frontmatter\nbody", "office", None)
            .expect("rewrite");
        assert!(next.starts_with("\u{feff}---\n"), "{next:?}");
        assert!(next.contains("description: new\n"));
        assert!(next.contains("# No frontmatter\nbody\n"), "{next:?}");
    }

    #[test]
    fn rewrite_skill_changes_the_name_and_keeps_unknown_fields() {
        let original = "---\nname: old\ndescription: old\nallowed-tools: Read\n# note\n---\nbody\n";
        let next =
            rewrite_skill(original, "new description", "body", "new-name", None).expect("rewrite");
        assert!(next.contains("name: new-name"));
        assert!(next.contains("description: new description"));
        assert!(next.contains("allowed-tools: Read"));
        assert!(next.contains("# note"));
        assert!(next.ends_with("---\n\nbody\n"));
    }

    #[test]
    fn rewrite_skill_replaces_advanced_fields_and_keeps_unmanaged_ones() {
        use haijiawe_server::control_route::SkillAdvanced;
        let original = concat!(
            "---\n",
            "name: office\n",
            "description: old\n",
            "argument-hint: old hint\n",
            "user-invocable: false\n",
            "allowed-tools: Read\n",
            "owner: platform\n",
            "---\n",
            "body\n",
        );
        let advanced = SkillAdvanced {
            argument_hint: "[path]".into(),
            user_invocable: Some(true),
            disable_model_invocation: Some(true),
            context: "fork".into(),
            paths: vec!["src/**/*.ts".into(), "docs".into()],
            allowed_tools: "Read, Grep".into(),
            license: "MIT".into(),
            compatibility: "claude-code".into(),
        };
        let next =
            rewrite_skill(original, "new", "body", "office", Some(&advanced)).expect("rewrite");
        assert!(next.contains("argument-hint: \"[path]\""), "{next:?}");
        assert!(next.contains("user-invocable: true"), "{next:?}");
        assert!(next.contains("disable-model-invocation: true"), "{next:?}");
        assert!(next.contains("context: fork"), "{next:?}");
        assert!(next.contains("paths: [src/**/*.ts, docs]"), "{next:?}");
        assert!(next.contains("allowed-tools: Read, Grep"), "{next:?}");
        assert!(
            next.contains("owner: platform"),
            "unknown key must stay: {next:?}"
        );
        assert_eq!(advanced_of(&next), advanced);

        let cleared = rewrite_skill(
            &next,
            "new",
            "body",
            "office",
            Some(&SkillAdvanced::default()),
        )
        .expect("clear");
        assert!(!cleared.contains("argument-hint:"), "{cleared:?}");
        assert!(!cleared.contains("user-invocable:"), "{cleared:?}");
        assert!(!cleared.contains("paths:"), "{cleared:?}");
        assert!(cleared.contains("owner: platform"), "{cleared:?}");
    }

    #[test]
    fn list_json_has_the_stable_shape() {
        let root = TempRoot::new("json");
        root.write(
            "office/SKILL.md",
            &skill_file("office", "Documents", "body\n"),
        );
        let root_text = root.path.to_string_lossy().into_owned();
        let (code, out, err) = run_bytes(&["list", "--json", "--root", &root_text]);
        assert_eq!(code, EXIT_OK, "stderr: {err}");
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("json");
        let mut keys: Vec<&str> = parsed
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["roots", "skills", "skipped", "warnings"]);
        let skill = &parsed["skills"][0];
        let mut fields: Vec<&str> = skill
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            vec!["description", "dir", "files", "name", "path", "root"]
        );
        assert_eq!(skill["name"], "office");
    }

    #[test]
    fn show_prints_the_path_and_the_body() {
        let root = TempRoot::new("show");
        root.write(
            "office/SKILL.md",
            &skill_file("office", "Documents", "the body\n"),
        );
        let root_text = root.path.to_string_lossy().into_owned();
        let (code, out, err) = run_bytes(&["show", "office", "--root", &root_text]);
        assert_eq!(code, EXIT_OK, "stderr: {err}");
        assert!(out.contains("skill: office"), "stdout: {out}");
        assert!(out.contains("SKILL.md"), "stdout: {out}");
        assert!(out.contains("the body"), "stdout: {out}");
    }

    #[test]
    fn an_unknown_name_exits_one_and_names_the_known_ones() {
        let root = TempRoot::new("unknown");
        root.write(
            "office/SKILL.md",
            &skill_file("office", "Documents", "body\n"),
        );
        let root_text = root.path.to_string_lossy().into_owned();
        let (code, out, err) = run_bytes(&["show", "nope", "--root", &root_text]);
        assert_eq!(code, EXIT_FAILURE);
        assert!(out.is_empty(), "stdout: {out}");
        assert!(err.contains("no skill named \"nope\""), "stderr: {err}");
        assert!(
            err.contains("office"),
            "stderr must name the known ones: {err}"
        );
    }

    #[test]
    fn show_without_a_name_is_a_usage_error() {
        let root = TempRoot::new("noname");
        let root_text = root.path.to_string_lossy().into_owned();
        let (code, _, err) = run_bytes(&["show", "--root", &root_text, "--json"]);
        assert_eq!(code, EXIT_USAGE);
        assert!(err.contains("needs a skill name"), "stderr: {err}");
    }

    #[test]
    fn a_skill_root_that_is_a_plain_file_lists_nothing() {
        let root = TempRoot::new("file");
        root.write("plain.txt", "not a root");
        let (code, out, err) = run_bytes(&[
            "list",
            "--root",
            &root.path.join("plain.txt").to_string_lossy(),
        ]);
        assert_eq!(code, EXIT_OK);
        assert!(out.contains("no skills under"), "stdout: {out}");
        assert!(
            err.contains("root is not a directory; skipped"),
            "the scanner's own words: {err}"
        );
    }
}
