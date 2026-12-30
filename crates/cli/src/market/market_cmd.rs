//! `h-agent market`: search an index, install a bundle, and take it back out.
//!
//! A bundle is a gzipped tarball whose digest is published in the index. The
//! crate does the verifying (`crates/market`); this command is the part that
//! knows where the index lives, where bundles go, and how to say what happened.
//!
//! Nothing here is fetched for `list`, `verify`, `remove` or `pack`: those read
//! or write local files. Only `search` and `install` need an index, and only
//! `install` downloads a tarball. `pack` is the producer step: it turns a plugin
//! directory into the tarball an index describes, using the market's own codec.

use std::io::Write;
use std::path::{Path, PathBuf};

use h_agent_market::{Bundle, Removed, Store};

use crate::flags::FlagParser;

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

pub const USAGE: &str = "usage: h-agent market <command> [flags]

Install bundles from an index into <dataDir>/market. A bundle is a gzipped
tarball; the index publishes its SHA-256 and the install refuses any tarball that
does not match, so a truncated or edited download never reaches `bundles/`.

A bundle carries a kind: a plugin (`plugin.json`), a skill (`SKILL.md`) or a
workbench (`WORKBENCH.md`). The kind is recorded in the index entry so the loader
that owns that directory finds it after install; an entry without `kind` is a
plugin, the only kind that existed before the field did.

commands:
  list                 show the installed bundles and their versions
  search <text>        list index entries whose name or description matches
  install <name>       install a bundle (accepts name or name@version)
  remove <name>        uninstall a bundle, refusing if a file was edited
  rollback <name>      restore the previous version kept by the last replacement;
                       `--snapshot <id>` picks an older kept snapshot instead
  verify [name]        report files whose digest no longer matches
  pack <dir>           pack a plugin, skill or workbench directory into a bundle tarball
  publish <dir>        pack every bundle directory under <dir>, build index.json
                       and sign it with --key (needs --base-url and --key)
  keyexpire <id> <date> set a trusted key's UTC YYYY-MM-DD expiry in trusted-keys.json
  keyrevoke <id>       mark a trusted key revoked in trusted-keys.json
  keygen <id>          generate a hybrid Ed25519 + ML-DSA-65 publisher key pair;
                       writes signing-key.json (secret) and trusted-keys.json;
                       --expires YYYY-MM-DD records a UTC expiry in the keyring
  sign <index.json>    add or replace the hybrid signature on every bundle in an
                       index using --key (the file written by `keygen`)

flags:
  --json               machine-readable output
  --data-dir <dir>     data directory (default: the h home's configured one)
  --root <dir>         market root (default: <dataDir>/market)
  --index <url>        index URL; required by `search` and `install`
  --force              replace an installed bundle after verifying it is unmodified;
                       keeps the old version if the replacement fails, and on success
                       keeps it as a rollback snapshot (up to five per bundle)
  --snapshot <id>      `rollback`: restore this kept snapshot id instead of the newest
  --require-signature  refuse a bundle whose index entry carries no signature
  --trusted-keys <f>   read trusted keys from <f> (default: <market root>/trusted-keys.json)
  --out <dir>          where `pack` writes the tarball or `keygen` writes the
                       key files (default: .)
  --key <file>         `sign`: publisher signing-key file from `keygen`
  --expires <date>     `keygen`/`keyexpire`: optional UTC YYYY-MM-DD key expiry date
  --base-url <url>     `pack`: URL prefix for the tarball; writes/merges index.json
  --kind <kind>        `pack`: plugin, skill or workbench (default: from the directory)
  --version <ver>      `pack`: version for a skill or workbench (default: 0.1.0)
  --os <os>            `pack`: target os for a native build (windows/linux/darwin)
  --arch <arch>        `pack`: target arch for a native build (amd64/arm64)
  -h, --help           this message

A requirement is an exact version or `*`. Ranges are refused on purpose: `*`
resolves only when the index publishes exactly one version of a name, because
picking the highest of several would be this tool making a choice the operator
did not.

exit codes: 0 ok, 1 failure, 2 usage
";

const VALUE_FLAGS: &[&str] = &[
    "data-dir",
    "root",
    "index",
    "out",
    "base-url",
    "kind",
    "version",
    "os",
    "arch",
    "trusted-keys",
    "snapshot",
    "key",
    "expires",
];

#[derive(Debug, Default, Clone)]
struct Options {
    json: bool,
    data_dir: String,
    root: String,
    index: String,
    force: bool,
    out: String,
    base_url: String,
    kind: String,
    version: String,
    os: String,
    arch: String,
    require_signature: bool,
    trusted_keys: String,
    snapshot: String,
    key: String,
    expires: String,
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
    let store = match store_of(&opt) {
        Ok(store) => store,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };

    let positional = positional(&reordered, &command);
    match command.as_str() {
        "list" => list(&store, &opt, stdout, stderr),
        "search" => search(&store, &opt, &positional, stdout, stderr),
        "install" => install(&store, &opt, &positional, stdout, stderr),
        "remove" => remove(&store, &opt, &positional, stdout, stderr),
        "rollback" => rollback(&store, &opt, &positional, stdout, stderr),
        "verify" => verify(&store, &opt, &positional, stdout, stderr),
        "pack" => pack(&opt, &positional, stdout, stderr),
        "publish" => publish(&opt, &positional, stdout, stderr),
        "keyexpire" => keyexpire(&opt, &positional, stdout, stderr),
        "keyrevoke" => keyrevoke(&opt, &positional, stdout, stderr),
        "keygen" => keygen(&opt, &positional, stdout, stderr),
        "sign" => sign_index(&opt, &positional, stdout, stderr),
        other => {
            let _ = writeln!(
                stderr,
                "h-agent market: unknown command {other:?}\n\n{USAGE}"
            );
            EXIT_USAGE
        }
    }
}

fn parse(args: &[String], stderr: &mut dyn Write) -> std::result::Result<Options, i32> {
    let mut opt = Options::default();
    let mut parser = FlagParser::new(args, "h-agent market", stderr);
    while let Some(flag) = parser.next_flag()? {
        match flag.name.as_str() {
            "json" if flag.inline.is_none() => opt.json = true,
            "force" if flag.inline.is_none() => opt.force = true,
            "data-dir" => opt.data_dir = parser.value(&flag)?,
            "root" => opt.root = parser.value(&flag)?,
            "index" => opt.index = parser.value(&flag)?,
            "out" => opt.out = parser.value(&flag)?,
            "base-url" => opt.base_url = parser.value(&flag)?,
            "kind" => opt.kind = parser.value(&flag)?,
            "version" => opt.version = parser.value(&flag)?,
            "os" => opt.os = parser.value(&flag)?,
            "arch" => opt.arch = parser.value(&flag)?,
            "require-signature" if flag.inline.is_none() => opt.require_signature = true,
            "trusted-keys" => opt.trusted_keys = parser.value(&flag)?,
            "snapshot" => opt.snapshot = parser.value(&flag)?,
            "key" => opt.key = parser.value(&flag)?,
            "expires" => opt.expires = parser.value(&flag)?,
            "" => {}
            other => {
                parser.unknown(other);
                return Err(EXIT_USAGE);
            }
        }
    }
    Ok(opt)
}

fn store_of(opt: &Options) -> h_agent_core::Result<Store> {
    if !opt.root.trim().is_empty() {
        return Ok(Store::new(PathBuf::from(opt.root.trim())));
    }
    let data_dir = if opt.data_dir.trim().is_empty() {
        crate::default_data_dir()?
    } else {
        PathBuf::from(opt.data_dir.trim())
    };
    Ok(Store::new(data_dir.join("market")))
}

/// The keyring this install checks against.
///
/// `--trusted-keys` names a file explicitly; otherwise the market root's own
/// `trusted-keys.json` is read, and its absence is not an error — an operator who
/// has configured no trust installs unsigned bundles and is refused signed ones.
fn trusted_keys(
    store: &Store,
    opt: &Options,
) -> h_agent_core::Result<Option<h_agent_market::TrustedKeys>> {
    if opt.trusted_keys.trim().is_empty() {
        return h_agent_market::TrustedKeys::load(store);
    }
    let path = PathBuf::from(opt.trusted_keys.trim());
    let bytes = std::fs::read(&path).map_err(|error| {
        h_agent_core::Error::new(
            h_agent_core::ErrorKind::NotFound,
            format!(
                "market: cannot read trusted keys {}: {error}",
                path.display()
            ),
        )
    })?;
    h_agent_market::TrustedKeys::parse(&bytes).map(Some)
}

fn positional<'a>(args: &'a [String], command: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut seen_command = false;
    while i < args.len() {
        let arg = args[i].as_str();
        if !seen_command && arg == command {
            seen_command = true;
            i += 1;
            continue;
        }
        if arg == "--" {
            i += 1;
            while i < args.len() {
                out.push(args[i].as_str());
                i += 1;
            }
            break;
        }
        if arg.starts_with("--") {
            let name = arg.trim_start_matches('-');
            if !name.contains('=') && VALUE_FLAGS.contains(&name) {
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        out.push(arg);
        i += 1;
    }
    out
}

fn fail(stderr: &mut dyn Write, command: &str, err: &h_agent_core::Error) -> i32 {
    let _ = writeln!(stderr, "{command}: {}", err.message());
    EXIT_FAILURE
}

fn list(store: &Store, opt: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let records = match h_agent_market::list(store) {
        Ok(records) => records,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };
    if opt.json {
        let rows: Vec<serde_json::Value> = records
            .iter()
            .map(|record| {
                let history = h_agent_market::history_of(store, &record.name)
                    .unwrap_or_default();
                let previous = history.first().map(|entry| entry.snapshot.record.version.clone());
                let history_json: Vec<serde_json::Value> = history
                    .iter()
                    .map(|entry| {
                        serde_json::json!({
                            "id": entry.id,
                            "version": entry.snapshot.record.version,
                            "replacedAt": entry.snapshot.replaced_at,
                            "replacedBy": entry.snapshot.replaced_by,
                        })
                    })
                    .collect();
                serde_json::json!({
                    "name": record.name,
                    "version": record.version,
                    "description": record.description.clone().unwrap_or_default(),
                    "author": record.author.clone().unwrap_or_default(),
                    "homepage": record.homepage.clone().unwrap_or_default(),
                    "kind": record.kind.clone().unwrap_or_default(),
                    "source": record.source.clone().unwrap_or_default(),
                    "sha256": record.sha256,
                    "installedAt": record.installed_at,
                    "signedBy": record.signed_by.clone().unwrap_or_default(),
                    "signatureStatus": if record.signed_by.is_some() { "verified" } else { "unsigned" },
                    "previousVersion": previous.unwrap_or_default(),
                    "history": history_json,
                    "files": record.files.len(),
                    "path": store.bundle_dir(&record.name).display().to_string(),
                })
            })
            .collect();
        return crate::write_json(
            stdout,
            stderr,
            "h-agent market",
            &serde_json::json!({
                "root": store.root().display().to_string(),
                "bundles": rows,
            }),
        );
    }
    if records.is_empty() {
        let _ = writeln!(
            stdout,
            "no bundles installed under {}",
            store.root().display()
        );
        return EXIT_OK;
    }
    let _ = writeln!(
        stdout,
        "{:<24} {:<12} {:>5}  installed",
        "name", "version", "files"
    );
    for record in &records {
        let _ = writeln!(
            stdout,
            "{:<24} {:<12} {:>5}  {}",
            record.name,
            record.version,
            record.files.len(),
            record.installed_at
        );
    }
    EXIT_OK
}

fn search(
    store: &Store,
    opt: &Options,
    positional: &[&str],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(needle) = positional.first() else {
        let _ = writeln!(stderr, "h-agent market: search needs a word to look for");
        return EXIT_USAGE;
    };
    let index = match fetch_index(opt, stdout, stderr) {
        Ok(index) => index,
        Err(code) => return code,
    };
    // The keyring only decides the `signatureStatus` label shown beside a
    // result; a broken or absent keyring never stops a search.
    let keyring: std::result::Result<Option<h_agent_market::TrustedKeys>, h_agent_core::Error> =
        trusted_keys(store, opt);
    let needle = needle.to_lowercase();
    let hits: Vec<&Bundle> = index
        .bundles
        .iter()
        .filter(|bundle| {
            bundle.name.to_lowercase().contains(&needle)
                || bundle.description.to_lowercase().contains(&needle)
        })
        .collect();
    // The host platform is reported alongside the rows, because "is there a
    // build for me" is the first question a native bundle raises and the answer
    // is not visible in a name and a version.
    let here = h_agent_market::host_platform();
    if opt.json {
        let rows: Vec<serde_json::Value> = hits
            .iter()
            .map(|bundle| {
                let (signed_by, status) = signature_view(bundle, &keyring);
                serde_json::json!({
                    "name": bundle.name,
                    "version": bundle.version,
                    "description": bundle.description,
                    "author": bundle.author.clone().unwrap_or_default(),
                    "homepage": bundle.homepage.clone().unwrap_or_default(),
                    "kind": bundle.kind.clone().unwrap_or_else(|| "plugin".to_string()),
                    "tarball": bundle.tarball,
                    "sha256": bundle.sha256,
                    "size": bundle.size,
                    "platform": bundle.platform_label(),
                    "fitsThisHost": bundle.fits(&here),
                    "signedBy": signed_by.unwrap_or_default(),
                    "signatureStatus": status,
                })
            })
            .collect();
        return crate::write_json(
            stdout,
            stderr,
            "h-agent market",
            &serde_json::json!({
                "query": needle,
                "host": here.label(),
                "bundles": rows,
            }),
        );
    }
    if hits.is_empty() {
        let _ = writeln!(stdout, "nothing in the index matches {needle:?}");
        return EXIT_OK;
    }
    let _ = writeln!(
        stdout,
        "{:<24} {:<12} {:<16}  description",
        "name", "version", "platform"
    );
    for bundle in &hits {
        let _ = writeln!(
            stdout,
            "{:<24} {:<12} {:<16}  {}",
            bundle.name,
            bundle.version,
            bundle.platform_label(),
            bundle.description
        );
    }
    // A hit that cannot be installed here is stated, not left to be discovered
    // by a failed install.
    let unusable = hits.iter().filter(|bundle| !bundle.fits(&here)).count();
    if unusable > 0 {
        let _ = writeln!(
            stderr,
            "h-agent market: {unusable} of {} row(s) have no build for {}; install would refuse them",
            hits.len(),
            here.label()
        );
    }
    EXIT_OK
}

fn install(
    store: &Store,
    opt: &Options,
    positional: &[&str],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(spec) = positional.first() else {
        let _ = writeln!(stderr, "h-agent market: install needs a bundle name");
        return EXIT_USAGE;
    };
    let (name, requirement) = match spec.split_once('@') {
        Some((name, version)) => (name, version),
        None => (*spec, "*"),
    };
    if name.trim().is_empty() {
        let _ = writeln!(stderr, "h-agent market: install needs a bundle name");
        return EXIT_USAGE;
    }
    let index = match fetch_index(opt, stdout, stderr) {
        Ok(index) => index,
        Err(code) => return code,
    };
    let bundle = match index.resolve(name, requirement) {
        Ok(bundle) => bundle.clone(),
        Err(err) => return fail(stderr, "h-agent market", &err),
    };
    let client = match market_client() {
        Ok(client) => client,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };
    // Only used to tell the operator, on a failed forced replacement, that the
    // version already on disk was left alone.
    let had_previous = opt.force && store.get(&bundle.name).ok().flatten().is_some();
    // Trust before downloading: a bundle signed by a key this root does not know
    // is a refusal about the index, and answering it after the transfer would
    // make an untrusted publisher cost bandwidth.
    let keys = match trusted_keys(store, opt) {
        Ok(keys) => keys,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };
    let policy = h_agent_market::SignaturePolicy {
        keys: keys.as_ref(),
        require: opt.require_signature,
    };
    let downloads = store.root().join("downloads");
    if let Err(err) = std::fs::create_dir_all(&downloads) {
        let _ = writeln!(
            stderr,
            "h-agent market: cannot create {}: {err}",
            downloads.display()
        );
        return EXIT_FAILURE;
    }
    let tarball = match h_agent_market::download(&client, &bundle, &downloads) {
        Ok(path) => path,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };
    let replaced = if opt.force {
        // `--force` is a transactional replacement: the new tarball is
        // downloaded, verified and unpacked before the old bundle is moved
        // aside, and a failure restores the old directory and record.
        match h_agent_market::replace_with(store, &bundle, &tarball, &policy) {
            Ok(replaced) => replaced,
            Err(err) => {
                let _ = std::fs::remove_file(&tarball);
                let note = if had_previous {
                    " (previous version kept unchanged)"
                } else {
                    ""
                };
                let _ = writeln!(stderr, "h-agent market: {}{note}", err.message());
                return EXIT_FAILURE;
            }
        }
    } else {
        match h_agent_market::install_with(store, &bundle, &tarball, &policy) {
            Ok(installed) => h_agent_market::Replaced {
                installed,
                replaced_version: None,
            },
            Err(err) => {
                let _ = std::fs::remove_file(&tarball);
                return fail(stderr, "h-agent market", &err);
            }
        }
    };
    let installed = replaced.installed;
    // The tarball has done its job: keeping it would double the disk cost of
    // every install and give a stale copy a chance to be reinstalled later.
    let _ = std::fs::remove_file(&tarball);
    // Source is informational: the install already succeeded, so a failure to
    // annotate the record must not turn it into a failed install.
    let _ = h_agent_market::record_source(store, &installed.name, &opt.index);
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "h-agent market",
            &serde_json::json!({
                "name": installed.name,
                "version": installed.version,
                "replaced": replaced.replaced_version,
                "path": installed.path.display().to_string(),
                "signedBy": installed.signed_by,
                "files": installed.files,
            }),
        );
    }
    match &replaced.replaced_version {
        Some(previous) => {
            let _ = writeln!(
                stdout,
                "{} {} installed ({} file(s)), replacing {previous}",
                installed.name,
                installed.version,
                installed.files.len()
            );
        }
        None => {
            let _ = writeln!(
                stdout,
                "{} {} installed ({} file(s))",
                installed.name,
                installed.version,
                installed.files.len()
            );
        }
    }
    let _ = writeln!(stdout, "  {}", installed.path.display());
    EXIT_OK
}

fn remove(
    store: &Store,
    opt: &Options,
    positional: &[&str],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(name) = positional.first() else {
        let _ = writeln!(stderr, "h-agent market: remove needs a bundle name");
        return EXIT_USAGE;
    };
    let removed = match h_agent_market::uninstall(store, name) {
        Ok(removed) => removed,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "h-agent market",
            &serde_json::json!({
                "name": removed.name,
                "version": removed.version,
                "files": removed.files,
                "directories": removed.directories,
            }),
        );
    }
    report_removed(stdout, &removed);
    EXIT_OK
}

fn report_removed(stdout: &mut dyn Write, removed: &Removed) {
    let _ = writeln!(
        stdout,
        "{} {} removed ({} file(s))",
        removed.name,
        removed.version,
        removed.files.len()
    );
}

fn rollback(
    store: &Store,
    opt: &Options,
    positional: &[&str],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(name) = positional.first() else {
        let _ = writeln!(stderr, "h-agent market: rollback needs a bundle name");
        return EXIT_USAGE;
    };
    let wanted = opt.snapshot.trim();
    let snapshot_id = (!wanted.is_empty()).then_some(wanted);
    let rolled = match h_agent_market::rollback_to(store, name, snapshot_id) {
        Ok(rolled) => rolled,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "h-agent market",
            &serde_json::json!({
                "name": rolled.name,
                "version": rolled.version,
                "displacedVersion": rolled.displaced_version,
                "path": rolled.path.display().to_string(),
                "signedBy": rolled.signed_by,
                "files": rolled.files,
            }),
        );
    }
    let _ = writeln!(
        stdout,
        "{} {} restored (rolled back from {})",
        rolled.name, rolled.version, rolled.displaced_version
    );
    let _ = writeln!(stdout, "  {}", rolled.path.display());
    EXIT_OK
}

/// How a search row's signature reads to an operator.
///
/// `signed_by` is whatever key id the index claims; the status says whether
/// that claim actually verified against this root's keyring. An unsigned entry
/// has no signer and the status `unsigned`.
fn signature_view(
    bundle: &Bundle,
    keyring: &std::result::Result<Option<h_agent_market::TrustedKeys>, h_agent_core::Error>,
) -> (Option<String>, &'static str) {
    let Some(signature) = &bundle.signature else {
        return (None, "unsigned");
    };
    let signed_by = Some(signature.key_id.clone());
    let status = match keyring {
        Err(_) => "unusable-keyring",
        Ok(None) => "no-keyring",
        Ok(Some(keys)) => match h_agent_market::verify(bundle, keys) {
            Ok(_) => "verified",
            Err(err)
                if err
                    .message()
                    .starts_with(h_agent_market::ERR_SIGNATURE_UNKNOWN_KEY) =>
            {
                "unknown-key"
            }
            Err(_) => "invalid",
        },
    };
    (signed_by, status)
}

fn verify(
    store: &Store,
    opt: &Options,
    positional: &[&str],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let names: Vec<String> = match positional.first() {
        Some(name) => vec![(*name).to_string()],
        None => match h_agent_market::list(store) {
            Ok(records) => records.into_iter().map(|record| record.name).collect(),
            Err(err) => return fail(stderr, "h-agent market", &err),
        },
    };
    if names.is_empty() {
        let _ = writeln!(
            stdout,
            "no bundles installed under {}",
            store.root().display()
        );
        return EXIT_OK;
    }
    let mut drifted: Vec<(String, Vec<String>)> = Vec::new();
    for name in &names {
        match h_agent_market::modified_files(store, name) {
            Ok(files) if !files.is_empty() => drifted.push((name.clone(), files)),
            Ok(_) => {}
            Err(err) => return fail(stderr, "h-agent market", &err),
        }
    }
    if opt.json {
        let rows: Vec<serde_json::Value> = drifted
            .iter()
            .map(|(name, files)| serde_json::json!({ "name": name, "modified": files }))
            .collect();
        let _ = serde_json::to_writer(&mut *stdout, &serde_json::json!({ "drift": rows }));
        let _ = writeln!(stdout);
    } else if drifted.is_empty() {
        let _ = writeln!(stdout, "every installed file still matches its digest");
    } else {
        for (name, files) in &drifted {
            let _ = writeln!(stdout, "{name}: {} file(s) changed", files.len());
            for file in files {
                let _ = writeln!(stdout, "  {file}");
            }
        }
        let _ = writeln!(
            stderr,
            "h-agent market: drift is not an error this command can fix; `remove` refuses too"
        );
    }
    // Drift is reported, not repaired, so a clean run is the only zero. A caller
    // that wants "did anything change" reads the output, not the exit code.
    if drifted.is_empty() {
        EXIT_OK
    } else {
        EXIT_FAILURE
    }
}

/// What `pack` learned about a directory before tarring it up.
struct PackMeta {
    name: String,
    version: String,
    description: String,
}

/// The `--kind` value, checked against the market's closed set.
fn requested_kind(opt: &Options) -> std::result::Result<Option<&'static str>, String> {
    let text = opt.kind.trim();
    if text.is_empty() {
        return Ok(None);
    }
    for kind in h_agent_market::KNOWN_KINDS {
        if kind == text {
            return Ok(Some(kind));
        }
    }
    Err(format!(
        "--kind {text:?} is not one of {}",
        h_agent_market::KNOWN_KINDS.join(", ")
    ))
}

/// Which kind a directory holds, read from the file that marks each one.
fn detect_kind(dir: &Path) -> Option<&'static str> {
    if dir.join("plugin.json").is_file() {
        Some("plugin")
    } else if dir.join("SKILL.md").is_file() {
        Some("skill")
    } else if dir.join("WORKBENCH.md").is_file() {
        Some("workbench")
    } else {
        None
    }
}

/// Read name, version and description for `kind` from the directory's own files.
///
/// A plugin's manifest already carries all three. A skill's `SKILL.md` and a
/// workbench's `WORKBENCH.md` carry a name and description in frontmatter but no
/// version, so the version comes from `--version` and defaults to `0.1.0`. The
/// directory is read through the same scanner the loader uses, so `pack` refuses
/// a skill or workbench the host would afterwards refuse to load.
fn bundle_meta(
    dir: &Path,
    kind: &'static str,
    opt: &Options,
) -> std::result::Result<PackMeta, String> {
    let explicit = opt.version.trim();
    let version_or = |default: &str| {
        if explicit.is_empty() {
            default.to_string()
        } else {
            explicit.to_string()
        }
    };
    match kind {
        "plugin" => {
            let manifest =
                h_agent_plugin::manifest::read(dir).map_err(|err| err.message().to_string())?;
            Ok(PackMeta {
                name: manifest.name,
                version: manifest.version,
                description: manifest.description,
            })
        }
        "skill" => {
            if !dir.join("SKILL.md").is_file() {
                return Err(format!("{} has no SKILL.md", dir.display()));
            }
            let parent = dir
                .parent()
                .ok_or_else(|| format!("{} has no parent directory", dir.display()))?;
            let leaf = dir
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let set = h_agent_skill::scan(std::slice::from_ref(&parent.to_path_buf()))
                .map_err(|err| format!("skill scan failed: {err}"))?;
            let skill = set
                .skills
                .iter()
                .find(|skill| {
                    Path::new(&skill.dir)
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().as_ref() == leaf.as_str())
                })
                .ok_or_else(|| {
                    let why = if set.skipped.is_empty() {
                        format!("{} is not a skill directory", dir.display())
                    } else {
                        set.skipped.join("; ")
                    };
                    format!("cannot pack {} as a skill: {why}", dir.display())
                })?;
            if !h_agent_market::index::is_safe_name(&skill.name) {
                return Err(format!(
                    "skill name {:?} is not a safe bundle name ([a-z0-9][a-z0-9._-]*, at most 64 characters)",
                    skill.name
                ));
            }
            if skill.description.trim().is_empty() {
                return Err(format!(
                    "skill {:?} has no description in its SKILL.md frontmatter; an index entry needs one",
                    skill.name
                ));
            }
            Ok(PackMeta {
                name: skill.name.clone(),
                version: version_or("0.1.0"),
                description: skill.description.clone(),
            })
        }
        "workbench" => {
            if !dir.join("WORKBENCH.md").is_file() {
                return Err(format!("{} has no WORKBENCH.md", dir.display()));
            }
            let parent = dir
                .parent()
                .ok_or_else(|| format!("{} has no parent directory", dir.display()))?;
            let leaf = dir
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let set = h_agent_workbench::scan(parent)
                .map_err(|err| format!("workbench scan failed: {}", err.message()))?;
            let pack = set.get(&leaf).ok_or_else(|| {
                format!(
                    "cannot pack {} as a workbench: no WORKBENCH.md declares slug {leaf:?}",
                    dir.display()
                )
            })?;
            if !h_agent_market::index::is_safe_name(&pack.slug) {
                return Err(format!(
                    "workbench slug {:?} is not a safe bundle name",
                    pack.slug
                ));
            }
            if pack.description.trim().is_empty() {
                return Err(format!(
                    "workbench {:?} has no description in its WORKBENCH.md frontmatter; an index entry needs one",
                    pack.slug
                ));
            }
            Ok(PackMeta {
                name: pack.slug.clone(),
                version: version_or("0.1.0"),
                description: pack.description.clone(),
            })
        }
        other => Err(format!("unknown bundle kind {other:?}")),
    }
}

/// Pack a plugin, skill or workbench directory into a bundle tarball, and
/// optionally an index entry.
///
/// This is the producer step that closes the loop `new -> pack -> install`: the
/// tarball is written with the market's own codec, so the digest printed here is
/// the one `install` will verify, by construction rather than by a second
/// implementation agreeing with the first. The kind is recorded in the entry so
/// the loader that owns the directory (plugin host, skill scanner, workbench
/// scanner) picks it up once installed.
fn pack(opt: &Options, positional: &[&str], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(dir) = positional.first() else {
        let _ = writeln!(stderr, "h-agent market: pack needs a bundle directory");
        return EXIT_USAGE;
    };
    let dir = match std::fs::canonicalize(dir) {
        Ok(dir) if dir.is_dir() => dir,
        Ok(_) => {
            let _ = writeln!(stderr, "h-agent market: {dir} is not a directory");
            return EXIT_FAILURE;
        }
        Err(err) => {
            let _ = writeln!(stderr, "h-agent market: cannot read {dir}: {err}");
            return EXIT_FAILURE;
        }
    };
    let kind = match requested_kind(opt) {
        Ok(Some(kind)) => kind,
        Ok(None) => match detect_kind(&dir) {
            Some(kind) => kind,
            None => {
                let _ = writeln!(
                    stderr,
                    "h-agent market: {} holds no plugin.json, SKILL.md or WORKBENCH.md; pass --kind only when one of those files is present",
                    dir.display()
                );
                return EXIT_FAILURE;
            }
        },
        Err(message) => {
            let _ = writeln!(stderr, "h-agent market: {message}");
            return EXIT_USAGE;
        }
    };
    let meta = match bundle_meta(&dir, kind, opt) {
        Ok(meta) => meta,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent market: {message}");
            return EXIT_FAILURE;
        }
    };

    // A native build declares both os and arch; a source plugin, a skill and a
    // workbench declare neither. Only a plugin can have a native build.
    let os = opt.os.trim();
    let arch = opt.arch.trim();
    let platform = match (os.is_empty(), arch.is_empty()) {
        (true, true) => None,
        (false, false) => {
            if !h_agent_market::KNOWN_OS.contains(&os) {
                let _ = writeln!(
                    stderr,
                    "h-agent market: --os {os:?} is not one of {}",
                    h_agent_market::KNOWN_OS.join(", ")
                );
                return EXIT_USAGE;
            }
            if !h_agent_market::KNOWN_ARCH.contains(&arch) {
                let _ = writeln!(
                    stderr,
                    "h-agent market: --arch {arch:?} is not one of {}",
                    h_agent_market::KNOWN_ARCH.join(", ")
                );
                return EXIT_USAGE;
            }
            Some((os.to_string(), arch.to_string()))
        }
        _ => {
            let _ = writeln!(
                stderr,
                "h-agent market: --os and --arch must be given together, or not at all"
            );
            return EXIT_USAGE;
        }
    };
    if platform.is_some() && kind != "plugin" {
        let _ = writeln!(
            stderr,
            "h-agent market: a {kind} bundle is platform-independent; drop --os and --arch"
        );
        return EXIT_USAGE;
    }

    let packed = match h_agent_market::pack_dir(&dir) {
        Ok(packed) => packed,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };

    let out = if opt.out.trim().is_empty() {
        PathBuf::from(".")
    } else {
        PathBuf::from(opt.out.trim())
    };
    if let Err(err) = std::fs::create_dir_all(&out) {
        let _ = writeln!(
            stderr,
            "h-agent market: cannot create {}: {err}",
            out.display()
        );
        return EXIT_FAILURE;
    }
    let suffix = match &platform {
        Some((os, arch)) => format!("-{os}-{arch}"),
        None => String::new(),
    };
    let filename = format!("{}-{}{}.tar.gz", meta.name, meta.version, suffix);
    let tarball_path = out.join(&filename);
    if let Err(err) = std::fs::write(&tarball_path, &packed.tarball) {
        let _ = writeln!(
            stderr,
            "h-agent market: cannot write {}: {err}",
            tarball_path.display()
        );
        return EXIT_FAILURE;
    }

    // With a base URL the tarball has a home, so an index entry can be written.
    // Without one the tarball is still produced, but its URL is the publisher's
    // to decide; the digest and size are printed so the entry can be completed.
    let base = opt.base_url.trim();
    let index_path = if base.is_empty() {
        None
    } else {
        let bundle = Bundle {
            name: meta.name.clone(),
            version: meta.version.clone(),
            description: meta.description.clone(),
            author: None,
            keywords: None,
            homepage: None,
            tarball: format!("{}/{}", base.trim_end_matches('/'), filename),
            sha256: packed.sha256.clone(),
            size: packed.size,
            engines: None,
            os: platform.as_ref().map(|(os, _)| os.clone()),
            arch: platform.as_ref().map(|(_, arch)| arch.clone()),
            // `pack` produces bytes, it does not claim authorship: whoever signs
            // the release adds `signature` to the entry by hand.
            signature: None,
            kind: Some(kind.to_string()),
        };
        match merge_index_entry(&out, bundle) {
            Ok(path) => Some(path),
            Err(err) => return fail(stderr, "h-agent market", &err),
        }
    };

    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "h-agent market",
            &serde_json::json!({
                "name": meta.name,
                "version": meta.version,
                "kind": kind,
                "tarball": tarball_path.display().to_string(),
                "sha256": packed.sha256,
                "size": packed.size,
                "files": packed.files,
                "platform": platform.map(|(os, arch)| format!("{os}/{arch}")),
                "index": index_path.map(|p| p.display().to_string()),
            }),
        );
    }
    let _ = writeln!(
        stdout,
        "packed {} {} ({} file(s))",
        meta.name,
        meta.version,
        packed.files.len()
    );
    let _ = writeln!(stdout, "  kind   {kind}");
    let _ = writeln!(stdout, "  {}", tarball_path.display());
    let _ = writeln!(stdout, "  sha256 {}", packed.sha256);
    let _ = writeln!(stdout, "  size   {}", packed.size);
    match index_path {
        Some(path) => {
            let _ = writeln!(stdout, "  index  {}", path.display());
        }
        None => {
            let _ = writeln!(
                stderr,
                "h-agent market: no --base-url, so no index was written; host the tarball and add an entry with this sha256 and size"
            );
        }
    }
    EXIT_OK
}

/// Pack every bundle directory under `root`, write one index and sign it.
/// This is the local, reproducible half of a release pipeline: CI only has to
/// provide the bundle sources, a base URL and the secret signing-key file.
fn discover_bundle_dirs(root: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(root)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();
    for path in entries {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        if !metadata.is_dir() {
            continue;
        }
        if path.join("plugin.json").is_file()
            || path.join("SKILL.md").is_file()
            || path.join("WORKBENCH.md").is_file()
        {
            found.push(path);
            continue;
        }
        discover_bundle_dirs(&path, found)?;
    }
    Ok(())
}

fn publish(
    opt: &Options,
    positional: &[&str],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(root_arg) = positional.first() else {
        let _ = writeln!(stderr, "h-agent market: publish needs a bundle directory");
        return EXIT_USAGE;
    };
    if opt.base_url.trim().is_empty() {
        let _ = writeln!(stderr, "h-agent market: publish needs --base-url");
        return EXIT_USAGE;
    }
    if opt.key.trim().is_empty() {
        let _ = writeln!(stderr, "h-agent market: publish needs --key");
        return EXIT_USAGE;
    }
    let root = Path::new(root_arg);
    if !root.is_dir() {
        let _ = writeln!(
            stderr,
            "h-agent market: publish root {} is not a directory",
            root.display()
        );
        return EXIT_FAILURE;
    }
    let out = if opt.out.trim().is_empty() {
        PathBuf::from(".")
    } else {
        PathBuf::from(opt.out.trim())
    };
    let index_path = out.join("index.json");
    if index_path.exists() {
        let _ = writeln!(
            stderr,
            "h-agent market: {} already exists; choose a fresh --out so stale entries are not republished",
            index_path.display()
        );
        return EXIT_FAILURE;
    }
    let mut dirs = Vec::new();
    if let Err(err) = discover_bundle_dirs(root, &mut dirs) {
        let _ = writeln!(
            stderr,
            "h-agent market: cannot scan {}: {err}",
            root.display()
        );
        return EXIT_FAILURE;
    }
    dirs.sort();
    if dirs.is_empty() {
        let _ = writeln!(
            stderr,
            "h-agent market: no bundle directories found under {}",
            root.display()
        );
        return EXIT_FAILURE;
    }
    let mut pack_opt = opt.clone();
    pack_opt.json = false;
    let mut sign_opt = opt.clone();
    sign_opt.json = false;
    for dir in &dirs {
        let path = dir.display().to_string();
        let mut sink = Vec::new();
        let code = if opt.json {
            pack(&pack_opt, &[path.as_str()], &mut sink, stderr)
        } else {
            pack(&pack_opt, &[path.as_str()], stdout, stderr)
        };
        if code != EXIT_OK {
            return code;
        }
    }
    let index_arg = index_path.display().to_string();
    let mut sign_sink = Vec::new();
    let code = if opt.json {
        sign_index(&sign_opt, &[index_arg.as_str()], &mut sign_sink, stderr)
    } else {
        sign_index(opt, &[index_arg.as_str()], stdout, stderr)
    };
    if code != EXIT_OK {
        return code;
    }
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "h-agent market",
            &serde_json::json!({
                "index": index_path.display().to_string(),
                "bundles": dirs.len(),
                "signed": true,
                "key": opt.key.trim(),
            }),
        );
    }
    let _ = writeln!(
        stdout,
        "published {} bundle(s) to {}",
        dirs.len(),
        index_path.display()
    );
    EXIT_OK
}

fn keyring_path(opt: &Options, store: &Store) -> PathBuf {
    if opt.trusted_keys.trim().is_empty() {
        store.root().join(h_agent_market::TRUSTED_KEYS_NAME)
    } else {
        PathBuf::from(opt.trusted_keys.trim())
    }
}

fn load_keyring(path: &Path) -> Result<h_agent_market::TrustedKeys, String> {
    let bytes =
        std::fs::read(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    h_agent_market::TrustedKeys::parse(&bytes).map_err(|err| err.message().to_string())
}

fn write_keyring(path: &Path, keys: &h_agent_market::TrustedKeys) -> Result<(), String> {
    let bytes = h_agent_market::encode_keys(keys);
    // Validate before touching the operator's keyring.
    h_agent_market::TrustedKeys::parse(bytes.as_bytes())
        .map_err(|err| err.message().to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
    }
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|err| format!("cannot write {}: {err}", tmp.display()))?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("cannot replace {}: {err}", path.display()));
    }
    Ok(())
}

fn keyexpire(
    opt: &Options,
    positional: &[&str],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let (Some(id), Some(date)) = (positional.first(), positional.get(1)) else {
        let _ = writeln!(stderr, "h-agent market: keyexpire needs <id> <YYYY-MM-DD>");
        return EXIT_USAGE;
    };
    let store = match store_of(opt) {
        Ok(store) => store,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };
    let path = keyring_path(opt, &store);
    let mut keys = match load_keyring(&path) {
        Ok(keys) => keys,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent market: {err}");
            return EXIT_FAILURE;
        }
    };
    let Some(key) = keys.keys.iter_mut().find(|key| key.id == *id) else {
        let _ = writeln!(
            stderr,
            "h-agent market: key {id:?} is not in {}",
            path.display()
        );
        return EXIT_FAILURE;
    };
    key.expires_at = Some(date.trim().to_string());
    if let Err(err) = write_keyring(&path, &keys) {
        let _ = writeln!(stderr, "h-agent market: {err}");
        return EXIT_FAILURE;
    }
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "h-agent market",
            &serde_json::json!({"id": id, "expiresAt": date.trim(), "trustedKeys": path.display().to_string()}),
        );
    }
    let _ = writeln!(stdout, "key {id:?} expires at {} (UTC)", date.trim());
    EXIT_OK
}

fn keyrevoke(
    opt: &Options,
    positional: &[&str],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(id) = positional.first() else {
        let _ = writeln!(stderr, "h-agent market: keyrevoke needs a key id");
        return EXIT_USAGE;
    };
    let store = match store_of(opt) {
        Ok(store) => store,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };
    let path = keyring_path(opt, &store);
    let mut keys = match load_keyring(&path) {
        Ok(keys) => keys,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent market: {err}");
            return EXIT_FAILURE;
        }
    };
    let Some(key) = keys.keys.iter_mut().find(|key| key.id == *id) else {
        let _ = writeln!(
            stderr,
            "h-agent market: key {id:?} is not in {}",
            path.display()
        );
        return EXIT_FAILURE;
    };
    key.revoked = true;
    if let Err(err) = write_keyring(&path, &keys) {
        let _ = writeln!(stderr, "h-agent market: {err}");
        return EXIT_FAILURE;
    }
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "h-agent market",
            &serde_json::json!({"id": id, "revoked": true, "trustedKeys": path.display().to_string()}),
        );
    }
    let _ = writeln!(stdout, "key {id:?} marked revoked");
    EXIT_OK
}

/// Generate a hybrid publisher key pair. The secret document is written first
/// with owner-only permissions where the platform supports them; the public
/// `trusted-keys.json` is ready to hand to `install --trusted-keys`.
fn keygen(
    opt: &Options,
    positional: &[&str],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(id) = positional.first() else {
        let _ = writeln!(stderr, "h-agent market: keygen needs a key id");
        return EXIT_USAGE;
    };
    let (secret, mut public) = match h_agent_market::SigningKeyFile::generate(id) {
        Ok(pair) => pair,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };
    if !opt.expires.trim().is_empty() {
        public.expires_at = Some(opt.expires.trim().to_string());
    }
    let keys = h_agent_market::TrustedKeys {
        version: h_agent_market::TRUSTED_KEYS_VERSION,
        keys: vec![public],
    };
    let keys_text = h_agent_market::encode_keys(&keys);
    if let Err(err) = h_agent_market::TrustedKeys::parse(keys_text.as_bytes()) {
        return fail(stderr, "h-agent market", &err);
    }
    let out = if opt.out.trim().is_empty() {
        PathBuf::from(".")
    } else {
        PathBuf::from(opt.out.trim())
    };
    if let Err(err) = std::fs::create_dir_all(&out) {
        let _ = writeln!(
            stderr,
            "h-agent market: cannot create {}: {err}",
            out.display()
        );
        return EXIT_FAILURE;
    }
    let key_path = out.join("signing-key.json");
    let keys_path = out.join("trusted-keys.json");
    if key_path.exists() || keys_path.exists() {
        let _ = writeln!(
            stderr,
            "h-agent market: {} or {} already exists; choose another --out instead of overwriting a signing key",
            key_path.display(),
            keys_path.display()
        );
        return EXIT_FAILURE;
    }
    let secret_text = match serde_json::to_string_pretty(&secret) {
        Ok(text) => text,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent market: cannot encode signing key: {err}");
            return EXIT_FAILURE;
        }
    };
    if let Err(err) = write_secret_file(&key_path, secret_text.as_bytes()) {
        let _ = writeln!(
            stderr,
            "h-agent market: cannot write {}: {err}",
            key_path.display()
        );
        return EXIT_FAILURE;
    }
    if let Err(err) = std::fs::write(&keys_path, keys_text) {
        let _ = std::fs::remove_file(&key_path);
        let _ = writeln!(
            stderr,
            "h-agent market: cannot write {}: {err}",
            keys_path.display()
        );
        return EXIT_FAILURE;
    }
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "h-agent market",
            &serde_json::json!({
                "id": id,
                "signingKey": key_path.display().to_string(),
                "trustedKeys": keys_path.display().to_string(),
                "expiresAt": opt.expires.trim(),
            }),
        );
    }
    let _ = writeln!(
        stdout,
        "generated hybrid signing key {id:?} (Ed25519 + ML-DSA-65)"
    );
    let _ = writeln!(stdout, "  secret  {}", key_path.display());
    let _ = writeln!(stdout, "  public  {}", keys_path.display());
    let _ = writeln!(
        stderr,
        "h-agent market: keep {} secret; distribute {} to installers",
        key_path.display(),
        keys_path.display()
    );
    EXIT_OK
}

/// Create a secret key file without overwriting an existing one; on Unix the
/// file is created with mode 0600.
fn write_secret_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)
}

/// Sign every bundle in an index with the publisher key. The index is parsed
/// and each resulting signature is verified with the same code installs use
/// before the updated document is written back.
fn sign_index(
    opt: &Options,
    positional: &[&str],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(index_arg) = positional.first() else {
        let _ = writeln!(stderr, "h-agent market: sign needs an index.json path");
        return EXIT_USAGE;
    };
    if opt.key.trim().is_empty() {
        let _ = writeln!(
            stderr,
            "h-agent market: sign needs --key <signing-key.json>"
        );
        return EXIT_USAGE;
    }
    let key_bytes = match std::fs::read(opt.key.trim()) {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "h-agent market: cannot read signing key {}: {err}",
                opt.key.trim()
            );
            return EXIT_FAILURE;
        }
    };
    let key = match h_agent_market::SigningKeyFile::parse(&key_bytes) {
        Ok(key) => key,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };
    let public = match key.trusted_key() {
        Ok(public) => public,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };
    let path = PathBuf::from(index_arg);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "h-agent market: cannot read {}: {err}",
                path.display()
            );
            return EXIT_FAILURE;
        }
    };
    let mut index = match h_agent_market::Index::parse(&bytes) {
        Ok(index) => index,
        Err(err) => return fail(stderr, "h-agent market", &err),
    };
    if index.bundles.is_empty() {
        let _ = writeln!(
            stderr,
            "h-agent market: {} publishes no bundles to sign",
            path.display()
        );
        return EXIT_FAILURE;
    }
    let keyring = h_agent_market::TrustedKeys {
        version: h_agent_market::TRUSTED_KEYS_VERSION,
        keys: vec![public],
    };
    let mut signed = Vec::new();
    for bundle in &mut index.bundles {
        match key.sign(&bundle.name, &bundle.version, &bundle.sha256) {
            Ok(signature) => bundle.signature = Some(signature),
            Err(err) => return fail(stderr, "h-agent market", &err),
        }
        if let Err(err) = h_agent_market::verify(bundle, &keyring) {
            return fail(stderr, "h-agent market", &err);
        }
        signed.push(format!("{}@{}", bundle.name, bundle.version));
    }
    let doc = serde_json::json!({
        "version": h_agent_market::INDEX_VERSION,
        "bundles": index.bundles,
    });
    let text = match serde_json::to_string_pretty(&doc) {
        Ok(text) => text,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent market: cannot encode index: {err}");
            return EXIT_FAILURE;
        }
    };
    if let Err(err) = std::fs::write(&path, text) {
        let _ = writeln!(
            stderr,
            "h-agent market: cannot write {}: {err}",
            path.display()
        );
        return EXIT_FAILURE;
    }
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "h-agent market",
            &serde_json::json!({
                "index": path.display().to_string(),
                "keyId": key.id,
                "signed": signed,
            }),
        );
    }
    let _ = writeln!(
        stdout,
        "signed {} bundle(s) with {:?}: {}",
        signed.len(),
        key.id,
        signed.join(", ")
    );
    EXIT_OK
}

/// Add or replace one bundle in `<out>/index.json`, keeping the other entries.
///
/// The merged document is re-validated before it is written, so a pack cannot
/// leave behind an index the consumer would refuse. The key is name + version +
/// os + arch, the same one the index enforces.
fn merge_index_entry(out: &Path, bundle: Bundle) -> h_agent_core::Result<PathBuf> {
    let index_path = out.join("index.json");
    let mut bundles: Vec<Bundle> = if index_path.exists() {
        let bytes = std::fs::read(&index_path).map_err(|err| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Io,
                format!("cannot read {}: {err}", index_path.display()),
            )
        })?;
        h_agent_market::Index::parse(&bytes)?.bundles
    } else {
        Vec::new()
    };
    let key = |b: &Bundle| {
        (
            b.name.clone(),
            b.version.clone(),
            b.os.clone(),
            b.arch.clone(),
        )
    };
    if let Some(position) = bundles.iter().position(|b| key(b) == key(&bundle)) {
        bundles[position] = bundle;
    } else {
        bundles.push(bundle);
    }
    let mut index = h_agent_market::Index { bundles };
    index.validate()?;
    let doc = serde_json::json!({
        "version": h_agent_market::INDEX_VERSION,
        "bundles": index.bundles,
    });
    let text = serde_json::to_string_pretty(&doc).map_err(|err| {
        h_agent_core::Error::new(
            h_agent_core::ErrorKind::Json,
            format!("cannot encode index: {err}"),
        )
    })?;
    std::fs::write(&index_path, text).map_err(|err| {
        h_agent_core::Error::new(
            h_agent_core::ErrorKind::Io,
            format!("cannot write {}: {err}", index_path.display()),
        )
    })?;
    Ok(index_path)
}

fn market_client() -> h_agent_core::Result<h_agent_net::Client> {
    // The default 2 MiB body cap is right for an index and wrong for a tarball,
    // so the download client is the one place that raises it.
    h_agent_net::Client::new(h_agent_net::ClientOptions {
        max_bytes: 64 << 20,
        user_agent: format!("h/{} (market)", crate::VERSION),
        ..Default::default()
    })
}

fn fetch_index(
    opt: &Options,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> std::result::Result<h_agent_market::Index, i32> {
    let _ = stdout;
    if opt.index.trim().is_empty() {
        let _ = writeln!(
            stderr,
            "h-agent market: no index configured; pass --index <url> (there is no default: an index this tool invented would be an index nobody published)"
        );
        return Err(EXIT_USAGE);
    }
    let client = match market_client() {
        Ok(client) => client,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent market: {}", err.message());
            return Err(EXIT_FAILURE);
        }
    };
    let response = match client.get(opt.index.trim()) {
        Ok(response) => response,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent market: {}", err.message());
            return Err(EXIT_FAILURE);
        }
    };
    if !response.is_success() {
        let _ = writeln!(
            stderr,
            "h-agent market: the index answered {}",
            response.error_summary()
        );
        return Err(EXIT_FAILURE);
    }
    match h_agent_market::Index::parse(&response.body) {
        Ok(index) => Ok(index),
        Err(err) => {
            let _ = writeln!(stderr, "h-agent market: {}", err.message());
            Err(EXIT_FAILURE)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_market(args: &[&str]) -> (i32, String, String) {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        let mut stdout: Vec<u8> = Vec::new();
        let mut stderr: Vec<u8> = Vec::new();
        let code = run(&args, &mut stdout, &mut stderr);
        (
            code,
            String::from_utf8_lossy(&stdout).to_string(),
            String::from_utf8_lossy(&stderr).to_string(),
        )
    }

    fn scratch(tag: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "agent-market-cli-{}-{tag}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create scratch");
        path
    }

    #[test]
    fn the_usage_names_every_command() {
        for command in [
            "list", "search", "install", "remove", "rollback", "verify", "pack", "keygen", "sign",
        ] {
            assert!(
                USAGE.contains(&format!("  {command}")),
                "usage lacks {command}"
            );
        }
    }

    /// A minimal plugin directory: a manifest and one entry file.
    fn plugin_dir(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).expect("create plugin dir");
        std::fs::write(
            dir.join("plugin.json"),
            format!(
                "{{\"name\":\"{name}\",\"version\":\"1.0.0\",\"description\":\"a test plugin\",\"runtime\":\"node\",\"entry\":\"index.js\"}}"
            ),
        )
        .expect("write manifest");
        std::fs::write(dir.join("index.js"), "// a plugin\n").expect("write entry");
        dir
    }

    #[test]
    fn pack_produces_a_tarball_and_index_the_consumer_installs() {
        let root = scratch("pack-roundtrip");
        let dir = plugin_dir(&root, "hello");
        let out = root.join("dist");
        let (code, stdout, stderr) = run_market(&[
            "pack",
            &dir.display().to_string(),
            "--out",
            &out.display().to_string(),
            "--base-url",
            "https://example.invalid/plugins",
        ]);
        assert_eq!(code, 0, "{stderr}");
        assert!(stdout.contains("packed hello 1.0.0"));

        // The index the packer wrote must parse and resolve to the bundle.
        let index_bytes = std::fs::read(out.join("index.json")).expect("index written");
        let index = h_agent_market::Index::parse(&index_bytes).expect("index parses");
        let bundle = index.resolve("hello", "1.0.0").expect("resolve");
        assert_eq!(
            bundle.tarball,
            "https://example.invalid/plugins/hello-1.0.0.tar.gz"
        );

        // The tarball on disk must match the digest the index declares, and the
        // consumer must install it — the whole producer/consumer loop, in process.
        let tarball = std::fs::read(out.join("hello-1.0.0.tar.gz")).expect("tarball");
        assert_eq!(h_agent_market::sha256_hex(&tarball), bundle.sha256);
        assert_eq!(tarball.len() as u64, bundle.size);
        let store = h_agent_market::Store::new(root.join("market"));
        let installed = h_agent_market::install_bytes(&store, bundle, &tarball)
            .expect("install the packed bundle");
        assert_eq!(installed.name, "hello");
        assert!(installed.files.iter().any(|f| f == "plugin.json"));
        assert!(installed.files.iter().any(|f| f == "index.js"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn keygen_and_sign_produce_an_index_the_consumer_verifies() {
        let root = scratch("keygen-sign");
        let keys_out = root.join("keys");
        let (code, stdout, stderr) =
            run_market(&["keygen", "acme", "--out", &keys_out.display().to_string()]);
        assert_eq!(code, 0, "{stderr}");
        assert!(stdout.contains("generated hybrid signing key \"acme\""));
        let key_path = keys_out.join("signing-key.json");
        let keys_path = keys_out.join("trusted-keys.json");
        assert!(key_path.is_file() && keys_path.is_file());
        let dated_out = root.join("dated-keys");
        let (code, stdout, stderr) = run_market(&[
            "keygen",
            "dated",
            "--out",
            &dated_out.display().to_string(),
            "--expires",
            "2027-01-01",
            "--json",
        ]);
        assert_eq!(code, 0, "{stderr}");
        assert!(stdout.contains("2027-01-01"), "{stdout}");
        let dated = h_agent_market::TrustedKeys::parse(
            &std::fs::read(dated_out.join("trusted-keys.json")).expect("dated keyring"),
        )
        .expect("dated keyring parses");
        assert_eq!(dated.keys[0].expires_at.as_deref(), Some("2027-01-01"));
        let bad_out = root.join("bad-keys");
        let (code, _, stderr) = run_market(&[
            "keygen",
            "bad",
            "--out",
            &bad_out.display().to_string(),
            "--expires",
            "2026-02-30",
        ]);
        assert_eq!(code, 1);
        assert!(stderr.contains("expiresAt"), "{stderr}");
        assert!(!bad_out.exists());

        // Refuses to overwrite an existing signing key directory.
        let (code, _, stderr) =
            run_market(&["keygen", "acme", "--out", &keys_out.display().to_string()]);
        assert_eq!(code, 1);
        assert!(stderr.contains("already exists"), "{stderr}");

        let plugin = plugin_dir(&root, "hello");
        let dist = root.join("dist");
        let (code, _, stderr) = run_market(&[
            "pack",
            &plugin.display().to_string(),
            "--out",
            &dist.display().to_string(),
            "--base-url",
            "https://example.invalid/plugins",
        ]);
        assert_eq!(code, 0, "{stderr}");
        let index_path = dist.join("index.json");
        let (code, stdout, stderr) = run_market(&[
            "sign",
            &index_path.display().to_string(),
            "--key",
            &key_path.display().to_string(),
        ]);
        assert_eq!(code, 0, "{stderr}");
        assert!(
            stdout.contains("signed 1 bundle(s) with \"acme\""),
            "{stdout}"
        );

        let keys = h_agent_market::TrustedKeys::parse(
            &std::fs::read(&keys_path).expect("trusted keys readable"),
        )
        .expect("trusted keys parse");
        let index =
            h_agent_market::Index::parse(&std::fs::read(&index_path).expect("index readable"))
                .expect("index parses");
        let bundle = index.resolve("hello", "1.0.0").expect("resolve");
        assert_eq!(
            h_agent_market::verify(bundle, &keys).expect("hybrid signature verifies"),
            "acme"
        );

        let (code, _, stderr) = run_market(&["sign", &index_path.display().to_string()]);
        assert_eq!(code, 2);
        assert!(stderr.contains("--key"), "{stderr}");
    }

    #[test]
    fn pack_without_a_base_url_writes_the_tarball_but_no_index() {
        let root = scratch("pack-nourl");
        let dir = plugin_dir(&root, "solo");
        let out = root.join("dist");
        let (code, _stdout, stderr) = run_market(&[
            "pack",
            &dir.display().to_string(),
            "--out",
            &out.display().to_string(),
        ]);
        assert_eq!(code, 0);
        assert!(out.join("solo-1.0.0.tar.gz").is_file());
        assert!(!out.join("index.json").exists());
        assert!(stderr.contains("no --base-url"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pack_refuses_half_a_platform() {
        let root = scratch("pack-halfplatform");
        let dir = plugin_dir(&root, "half");
        let (code, _stdout, stderr) = run_market(&[
            "pack",
            &dir.display().to_string(),
            "--os",
            "linux",
            "--out",
            &root.join("dist").display().to_string(),
        ]);
        assert_eq!(code, 2);
        assert!(stderr.contains("together"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pack_replaces_an_existing_entry_for_the_same_name_version_platform() {
        let root = scratch("pack-merge");
        let dir = plugin_dir(&root, "dup");
        let out = root.join("dist");
        let out_str = out.display().to_string();
        let dir_str = dir.display().to_string();
        let base = "https://example.invalid/p";
        let (first, _, _) = run_market(&["pack", &dir_str, "--out", &out_str, "--base-url", base]);
        assert_eq!(first, 0);
        // Change the entry bytes so the digest differs, then pack again.
        std::fs::write(dir.join("index.js"), "// changed\n").expect("edit");
        let (second, _, _) = run_market(&["pack", &dir_str, "--out", &out_str, "--base-url", base]);
        assert_eq!(second, 0);
        let index =
            h_agent_market::Index::parse(&std::fs::read(out.join("index.json")).expect("index"))
                .expect("parse");
        assert_eq!(
            index.bundles.len(),
            1,
            "the entry was replaced, not duplicated"
        );
        let tarball = std::fs::read(out.join("dup-1.0.0.tar.gz")).expect("tarball");
        assert_eq!(
            index.bundles[0].sha256,
            h_agent_market::sha256_hex(&tarball)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn list_json_and_rollback_carry_origin_signature_and_previous_version() {
        use h_agent_market::{
            install_bytes, pack_dir, record_source, replace_with, SignaturePolicy,
        };

        let root = scratch("rollback-cli");
        let market_root = root.join("market");
        let store = Store::new(&market_root);
        let pack = |name: &str, version: &str, body: &str| {
            let dir = plugin_dir(&root, name);
            std::fs::write(dir.join("index.js"), body).expect("write entry");
            std::fs::write(
                dir.join("plugin.json"),
                format!(
                    "{{\"name\":\"{name}\",\"version\":\"{version}\",\"description\":\"a test plugin\",\"runtime\":\"node\",\"entry\":\"index.js\"}}"
                ),
            )
            .expect("write manifest");
            let packed = pack_dir(&dir).expect("pack");
            let bundle = Bundle {
                name: name.to_string(),
                version: version.to_string(),
                description: "a test plugin".to_string(),
                author: Some("acme".to_string()),
                keywords: None,
                homepage: Some("https://example.invalid/hello".to_string()),
                tarball: format!("https://example.invalid/{name}-{version}.tar.gz"),
                sha256: packed.sha256.clone(),
                size: packed.size,
                engines: None,
                os: None,
                arch: None,
                signature: None,
                kind: Some("plugin".to_string()),
            };
            (bundle, packed.tarball)
        };

        let (first, first_tar) = pack("hello", "1.0.0", "// v1\n");
        install_bytes(&store, &first, &first_tar).expect("install 1.0.0");
        let (second, second_tar) = pack("hello", "2.0.0", "// v2\n");
        replace_with(
            &store,
            &second,
            &{
                let path = root.join("second.tar.gz");
                std::fs::write(&path, &second_tar).expect("write tarball");
                path
            },
            &SignaturePolicy::default(),
        )
        .expect("replace with 2.0.0");
        record_source(&store, "hello", "https://example.invalid/index.json").expect("source");

        let market_arg = market_root.display().to_string();
        let (code, stdout, stderr) = run_market(&["list", "--root", &market_arg, "--json"]);
        assert_eq!(code, 0, "{stderr}");
        let listed: serde_json::Value = serde_json::from_str(&stdout).expect("list json");
        let row = &listed["bundles"][0];
        assert_eq!(row["name"], "hello");
        assert_eq!(row["version"], "2.0.0");
        assert_eq!(row["author"], "acme");
        assert_eq!(row["homepage"], "https://example.invalid/hello");
        assert_eq!(row["kind"], "plugin");
        assert_eq!(row["source"], "https://example.invalid/index.json");
        assert_eq!(row["signatureStatus"], "unsigned");
        assert_eq!(row["signedBy"], "");
        assert_eq!(
            row["previousVersion"], "1.0.0",
            "a successful replacement keeps the displaced version as a rollback snapshot"
        );
        assert_eq!(row["sha256"], second.sha256);
        assert_eq!(row["history"].as_array().map(Vec::len), Some(1));
        assert_eq!(row["history"][0]["version"], "1.0.0");

        let (third, third_tar) = pack("hello", "3.0.0", "// v3\n");
        replace_with(
            &store,
            &third,
            &{
                let path = root.join("third.tar.gz");
                std::fs::write(&path, &third_tar).expect("write tarball");
                path
            },
            &SignaturePolicy::default(),
        )
        .expect("replace with 3.0.0");
        let (code, stdout, stderr) = run_market(&["list", "--root", &market_arg, "--json"]);
        assert_eq!(code, 0, "{stderr}");
        let listed: serde_json::Value = serde_json::from_str(&stdout).expect("list json");
        let row = &listed["bundles"][0];
        assert_eq!(row["version"], "3.0.0");
        assert_eq!(row["previousVersion"], "2.0.0");
        assert_eq!(row["history"].as_array().map(Vec::len), Some(2));
        assert_eq!(row["history"][0]["id"], "0002");
        assert_eq!(row["history"][0]["version"], "2.0.0");
        assert_eq!(row["history"][1]["id"], "0001");
        assert_eq!(row["history"][1]["version"], "1.0.0");

        let (code, _stdout, stderr) = run_market(&[
            "rollback",
            "hello",
            "--root",
            &market_arg,
            "--snapshot",
            "9999",
            "--json",
        ]);
        assert_eq!(code, 1, "{stderr}");
        assert!(stderr.contains("no previous snapshot"), "{stderr}");

        let (code, stdout, stderr) = run_market(&[
            "rollback",
            "hello",
            "--root",
            &market_arg,
            "--snapshot",
            "0001",
            "--json",
        ]);
        assert_eq!(code, 0, "{stderr}");
        let rolled: serde_json::Value = serde_json::from_str(&stdout).expect("rollback json");
        assert_eq!(rolled["name"], "hello");
        assert_eq!(rolled["version"], "1.0.0");
        assert_eq!(rolled["displacedVersion"], "3.0.0");
        assert_eq!(
            std::fs::read_to_string(store.bundle_dir("hello").join("index.js")).expect("read"),
            "// v1\n"
        );

        let (code, stdout, stderr) = run_market(&["list", "--root", &market_arg, "--json"]);
        assert_eq!(code, 0, "{stderr}");
        let listed: serde_json::Value = serde_json::from_str(&stdout).expect("list json");
        assert_eq!(listed["bundles"][0]["version"], "1.0.0");
        assert_eq!(listed["bundles"][0]["previousVersion"], "");

        // A second rollback has nothing to restore and says so, not a panic.
        let (code, _stdout, stderr) =
            run_market(&["rollback", "hello", "--root", &market_arg, "--json"]);
        assert_eq!(code, 1, "{stderr}");
        assert!(stderr.contains("no previous version"), "{stderr}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn publish_packs_and_signs_every_bundle_under_a_root() {
        let root = scratch("publish");
        let keys_out = root.join("keys");
        let (code, _, stderr) = run_market(&[
            "keygen",
            "acme",
            "--expires",
            "2099-01-01",
            "--out",
            &keys_out.display().to_string(),
        ]);
        assert_eq!(code, 0, "{stderr}");
        let src = root.join("bundles");
        for name in ["alpha", "beta"] {
            let dir = plugin_dir(&src.join(name), name);
            assert!(dir.join("plugin.json").is_file());
        }
        let dist = root.join("dist");
        let (code, stdout, stderr) = run_market(&[
            "publish",
            &src.display().to_string(),
            "--out",
            &dist.display().to_string(),
            "--base-url",
            "https://example.invalid/plugins",
            "--key",
            &keys_out.join("signing-key.json").display().to_string(),
            "--json",
        ]);
        assert_eq!(code, 0, "{stderr}");
        let report: serde_json::Value = serde_json::from_str(&stdout).expect("publish JSON");
        assert_eq!(report["bundles"], 2, "{stdout}");
        assert_eq!(report["signed"], true, "{stdout}");
        let index = h_agent_market::Index::parse(
            &std::fs::read(dist.join("index.json")).expect("index written"),
        )
        .expect("published index parses");
        let mut names: Vec<&str> = index.bundles.iter().map(|b| b.name.as_str()).collect();
        names.sort();
        assert_eq!(names, vec!["alpha", "beta"]);
        assert!(index.bundles.iter().all(|b| b.signature.is_some()));
        let trusted = h_agent_market::TrustedKeys::parse(
            &std::fs::read(keys_out.join("trusted-keys.json")).expect("trusted keys"),
        )
        .expect("trusted keys parse");
        for bundle in &index.bundles {
            assert_eq!(
                h_agent_market::verify(bundle, &trusted).expect("published signature verifies"),
                "acme"
            );
        }
        let (code, _, stderr) = run_market(&[
            "publish",
            &src.display().to_string(),
            "--out",
            &dist.display().to_string(),
            "--base-url",
            "https://example.invalid/plugins",
            "--key",
            &keys_out.join("signing-key.json").display().to_string(),
        ]);
        assert_eq!(code, 1);
        assert!(stderr.contains("already exists"), "{stderr}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn keyexpire_and_keyrevoke_update_the_keyring_safely() {
        let root = scratch("key-policy");
        let keys_out = root.join("keys");
        let (code, _, stderr) =
            run_market(&["keygen", "acme", "--out", &keys_out.display().to_string()]);
        assert_eq!(code, 0, "{stderr}");
        let keys_path = keys_out.join("trusted-keys.json");
        let keys_arg = keys_path.display().to_string();
        let load = || {
            h_agent_market::TrustedKeys::parse(&std::fs::read(&keys_path).expect("keyring"))
                .expect("keyring parses")
        };
        let (code, stdout, stderr) = run_market(&[
            "keyexpire",
            "acme",
            "2027-01-01",
            "--trusted-keys",
            &keys_arg,
            "--json",
        ]);
        assert_eq!(code, 0, "{stderr}");
        assert!(stdout.contains("2027-01-01"), "{stdout}");
        assert_eq!(load().keys[0].expires_at.as_deref(), Some("2027-01-01"));
        let before = std::fs::read(&keys_path).expect("keyring");
        let (code, _, stderr) = run_market(&[
            "keyexpire",
            "acme",
            "2026-02-30",
            "--trusted-keys",
            &keys_arg,
        ]);
        assert_eq!(code, 1);
        assert!(stderr.contains("expiresAt"), "{stderr}");
        assert_eq!(std::fs::read(&keys_path).expect("keyring"), before);
        let (code, _, stderr) = run_market(&["keyrevoke", "acme", "--trusted-keys", &keys_arg]);
        assert_eq!(code, 0, "{stderr}");
        assert!(load().keys[0].revoked);
        let (code, _, stderr) = run_market(&["keyrevoke", "missing", "--trusted-keys", &keys_arg]);
        assert_eq!(code, 1);
        assert!(stderr.contains("not in"), "{stderr}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_search_signature_status_names_what_the_keyring_could_prove() {
        let keys_with = |id: &str| h_agent_market::TrustedKeys {
            version: 2,
            keys: vec![h_agent_market::TrustedKey {
                id: id.to_string(),
                ed25519: h_agent_core::codec::base64_encode_padded(&[0u8; 32]),
                ml_dsa65: h_agent_core::codec::base64_encode_padded(&[0u8; 1952]),
                expires_at: None,
                revoked: false,
            }],
        };
        let signed = |key_id: &str| Bundle {
            name: "alpha".to_string(),
            version: "1.0.0".to_string(),
            description: "d".to_string(),
            author: None,
            keywords: None,
            homepage: None,
            tarball: "https://example.invalid/a.tar.gz".to_string(),
            sha256: h_agent_market::sha256_hex(b"x"),
            size: 1,
            engines: None,
            os: None,
            arch: None,
            signature: Some(h_agent_market::Signature {
                key_id: key_id.to_string(),
                ed25519: h_agent_core::codec::base64_encode_padded(&[1u8; 64]),
                ml_dsa65: h_agent_core::codec::base64_encode_padded(&[2u8; 3309]),
            }),
            kind: None,
        };
        let mut unsigned = signed("acme");
        unsigned.signature = None;

        let ok_none: std::result::Result<Option<h_agent_market::TrustedKeys>, h_agent_core::Error> =
            Ok(None);
        assert_eq!(signature_view(&unsigned, &ok_none), (None, "unsigned"));
        assert_eq!(
            signature_view(&signed("acme"), &ok_none),
            (Some("acme".to_string()), "no-keyring")
        );
        let broken: std::result::Result<Option<h_agent_market::TrustedKeys>, h_agent_core::Error> =
            Err(h_agent_core::Error::new(
                h_agent_core::ErrorKind::Invalid,
                "bad keyring",
            ));
        assert_eq!(
            signature_view(&signed("acme"), &broken),
            (Some("acme".to_string()), "unusable-keyring")
        );
        let keys = keys_with("acme");
        assert_eq!(
            signature_view(&signed("other"), &Ok(Some(keys.clone()))),
            (Some("other".to_string()), "unknown-key")
        );
        assert_eq!(
            signature_view(&signed("acme"), &Ok(Some(keys))),
            (Some("acme".to_string()), "invalid")
        );
    }

    #[test]
    fn an_unknown_command_is_a_usage_error() {
        let (code, stdout, stderr) = run_market(&["nope"]);
        assert_eq!(code, 2);
        assert!(stdout.is_empty());
        assert!(stderr.contains("unknown command \"nope\""));
    }

    #[test]
    fn listing_an_empty_root_says_so_and_creates_nothing() {
        let root = scratch("list-empty");
        let target = root.join("market");
        let (code, stdout, _stderr) =
            run_market(&["list", "--root", &target.display().to_string()]);
        assert_eq!(code, 0);
        assert!(stdout.contains("no bundles installed"));
        assert!(
            !target.exists(),
            "a listing must not create the market root"
        );
    }

    #[test]
    fn installing_without_an_index_is_a_usage_error_and_names_the_flag() {
        let root = scratch("install-no-index");
        let (code, _stdout, stderr) = run_market(&[
            "install",
            "beta",
            "--root",
            &root.join("market").display().to_string(),
        ]);
        assert_eq!(code, 2);
        assert!(stderr.contains("--index"), "{stderr}");
    }

    #[test]
    fn install_and_remove_need_a_name() {
        for command in ["install", "remove", "rollback"] {
            let (code, _stdout, stderr) = run_market(&[command]);
            assert_eq!(code, 2, "{command}");
            assert!(
                stderr.contains("needs a bundle name"),
                "{command}: {stderr}"
            );
        }
    }

    #[test]
    fn a_bundle_name_splits_into_a_name_and_a_requirement() {
        let split = |spec: &str| match spec.split_once('@') {
            Some((name, version)) => (name.to_string(), version.to_string()),
            None => (spec.to_string(), "*".to_string()),
        };
        assert_eq!(split("beta"), ("beta".to_string(), "*".to_string()));
        assert_eq!(
            split("beta@1.2.3"),
            ("beta".to_string(), "1.2.3".to_string())
        );
    }

    #[test]
    fn verifying_an_empty_root_is_success() {
        let root = scratch("verify-empty");
        let target = root.join("market");
        let (code, stdout, _stderr) =
            run_market(&["verify", "--root", &target.display().to_string()]);
        assert_eq!(code, 0);
        assert!(stdout.contains("no bundles installed"));
    }

    #[test]
    fn an_unknown_flag_is_a_usage_error() {
        let (code, _stdout, stderr) = run_market(&["list", "--nope"]);
        assert_eq!(code, 2);
        assert!(stderr.contains("unknown flag --nope"), "{stderr}");
    }

    /// A minimal skill directory: SKILL.md frontmatter plus one attachment.
    fn skill_dir(root: &Path, name: &str) -> PathBuf {
        let dir = root.join("skills").join(name);
        std::fs::create_dir_all(dir.join("references")).expect("skill dir");
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: a test skill\n---\n\n# {name}\n"),
        )
        .expect("write SKILL.md");
        std::fs::write(dir.join("references").join("guide.md"), "guide\n").expect("write guide");
        dir
    }

    #[test]
    fn pack_detects_a_skill_records_the_kind_and_installs_it() {
        let root = scratch("pack-skill");
        let dir = skill_dir(&root, "helper");
        let out = root.join("dist");
        let (code, stdout, stderr) = run_market(&[
            "pack",
            &dir.display().to_string(),
            "--version",
            "1.2.0",
            "--out",
            &out.display().to_string(),
            "--base-url",
            "https://example.invalid/skills",
        ]);
        assert_eq!(code, 0, "{stderr}");
        assert!(stdout.contains("packed helper 1.2.0"), "{stdout}");
        assert!(stdout.contains("kind   skill"), "{stdout}");

        let index =
            h_agent_market::Index::parse(&std::fs::read(out.join("index.json")).expect("index"))
                .expect("index parses");
        let bundle = index.resolve("helper", "1.2.0").expect("resolve");
        assert_eq!(bundle.kind.as_deref(), Some("skill"));
        let tarball = std::fs::read(out.join("helper-1.2.0.tar.gz")).expect("tarball");
        let store = h_agent_market::Store::new(root.join("market"));
        let installed = h_agent_market::install_bytes(&store, bundle, &tarball)
            .expect("install the packed skill");
        assert!(installed.files.iter().any(|file| file == "SKILL.md"));
        assert!(installed
            .files
            .iter()
            .any(|file| file == "references/guide.md"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pack_detects_a_workbench_and_keeps_it_platform_independent() {
        let root = scratch("pack-workbench");
        let dir = root.join("packs").join("product");
        std::fs::create_dir_all(&dir).expect("workbench dir");
        std::fs::write(
            dir.join("WORKBENCH.md"),
            "---\nslug: product\nname: Product\ntools: [\"*\"]\ndescription: a test workbench\n---\n\n你是产品经理。\n",
        )
        .expect("write WORKBENCH.md");
        let out = root.join("dist");
        let out_str = out.display().to_string();
        let dir_str = dir.display().to_string();

        // A workbench is platform-independent; declaring a platform on one is a
        // usage error.
        let (code, _stdout, stderr) = run_market(&[
            "pack", &dir_str, "--os", "linux", "--arch", "amd64", "--out", &out_str,
        ]);
        assert_eq!(code, 2, "{stderr}");
        assert!(stderr.contains("platform-independent"), "{stderr}");

        let (code, stdout, stderr) = run_market(&[
            "pack",
            &dir_str,
            "--version",
            "0.2.0",
            "--out",
            &out_str,
            "--base-url",
            "https://example.invalid/packs",
        ]);
        assert_eq!(code, 0, "{stderr}");
        assert!(stdout.contains("packed product 0.2.0"), "{stdout}");
        let index =
            h_agent_market::Index::parse(&std::fs::read(out.join("index.json")).expect("index"))
                .expect("index parses");
        let bundle = index.resolve("product", "0.2.0").expect("resolve");
        assert_eq!(bundle.kind.as_deref(), Some("workbench"));
        let tarball = std::fs::read(out.join("product-0.2.0.tar.gz")).expect("tarball");
        let store = h_agent_market::Store::new(root.join("market"));
        let installed = h_agent_market::install_bytes(&store, bundle, &tarball)
            .expect("install the packed workbench");
        assert!(installed.files.iter().any(|file| file == "WORKBENCH.md"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pack_refuses_an_unknown_kind_and_a_kind_the_directory_does_not_hold() {
        let root = scratch("pack-kind");
        let dir = skill_dir(&root, "helper");
        let dir_str = dir.display().to_string();
        let out_str = root.join("dist").display().to_string();
        let (code, _stdout, stderr) =
            run_market(&["pack", &dir_str, "--kind", "theme", "--out", &out_str]);
        assert_eq!(code, 2, "{stderr}");
        assert!(stderr.contains("--kind \"theme\""), "{stderr}");

        // Declaring a workbench for a directory with no WORKBENCH.md fails
        // rather than packing a bundle no workbench loader would find.
        let (code, _stdout, stderr) =
            run_market(&["pack", &dir_str, "--kind", "workbench", "--out", &out_str]);
        assert_eq!(code, 1, "{stderr}");
        assert!(stderr.contains("WORKBENCH.md"), "{stderr}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
