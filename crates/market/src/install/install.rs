//! `install`, `uninstall`, `list` — the three operations that make a market a
//! market rather than a downloader.
//!
//! The shape of an install is **verify, extract aside, move, record**, in that
//! order, and every step exists because skipping it corrupts something:
//!
//! 1. the tarball's digest is checked before a single byte is extracted, so a
//!    tampered tarball never reaches the disk as files;
//! 2. extraction happens in `<root>/.staging/<unique>`, not in the bundle
//!    directory, so a tarball that fails halfway — a truncated entry, an unsafe
//!    path in the middle — leaves no half-installed bundle where the loader will
//!    find it;
//! 3. the staging directory is renamed into `bundles/<name>`, which is a single
//!    filesystem operation: either the bundle is entirely there or it is not;
//! 4. the record is written last, and if writing it fails the moved directory is
//!    removed again. The record is what makes the files owned; files without a
//!    record would be un-uninstallable.
//!
//! The shape of an uninstall is **verify everything, then delete**, because the
//! two ordered the other way round cannot be undone: proving every file intact
//! after having deleted half of them is not a proof, it is a report of damage.
//!
//! **Tamper refusal.** If a recorded file's digest no longer matches, uninstall
//! refuses the whole operation and names the file. Deleting a file the user
//! edited is data loss, and the user's edit is worth more than a tidy directory.

use std::collections::BTreeSet;
use std::fs;
#[cfg(any(windows, test))]
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
#[cfg(any(windows, test))]
use std::time::Duration;

use h_agent_core::Result;

use crate::error::{
    conflict_with, invalid_with, not_found_with, refuse_with, ERR_BUNDLE_KIND, ERR_EMPTY_BUNDLE,
    ERR_EXTRA_FILES, ERR_FILE_MODIFIED, ERR_NOT_INSTALLED, ERR_NO_PREVIOUS, ERR_RECORD_CORRUPT,
    ERR_UNSAFE_PATH,
};
use crate::gzip::{gunzip, is_gzip};
use crate::hash::sha256_hex;
use crate::index::{is_safe_name, is_safe_version, Bundle, KNOWN_KINDS};
use crate::signature::SignaturePolicy;
use crate::store::{
    digest_of_file, now_rfc3339, InstalledFile, InstalledRecord, InstalledSet, Store,
    RECORD_VERSION,
};
use crate::tar::parse_tar;
use crate::unpack::{unpack, Unpacked};

/// What an install did, for the caller to print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    pub version: String,
    /// The directory the files landed in, `<root>/bundles/<name>`.
    pub path: PathBuf,
    /// The trusted key that signed this bundle, when one did. `None` means the
    /// index carried no signature and the caller did not demand one.
    pub signed_by: Option<String>,
    /// The relative paths written, in archive order.
    pub files: Vec<String>,
}

/// What [`replace_with`] did: the new install and the version it displaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaced {
    pub installed: Installed,
    /// The version that was installed for the same name before this call, or
    /// `None` when the bundle was not installed yet.
    pub replaced_version: Option<String>,
}

/// The snapshot kept from the last replacement of a bundle.
///
/// Written only after a replacement succeeds: the old directory and its record
/// move under `<root>/.previous/<name>/` so a later [`rollback`] can put the
/// previous version back without asking the network for its tarball again.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviousInstall {
    /// The record the displaced version was installed with.
    pub record: InstalledRecord,
    /// When the replacement that kept this snapshot succeeded, RFC 3339 in UTC.
    pub replaced_at: String,
    /// The version that displaced it.
    pub replaced_by: String,
}

/// What [`rollback`] restored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RolledBack {
    pub name: String,
    /// The version now installed again (the previous one).
    pub version: String,
    /// The version that was installed before the rollback.
    pub displaced_version: String,
    pub path: PathBuf,
    pub signed_by: Option<String>,
    pub files: Vec<String>,
}

/// What an uninstall removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    pub name: String,
    pub version: String,
    /// The files deleted, relative to the bundle directory.
    pub files: Vec<String>,
    /// Directories removed after their files were, relative to the bundle
    /// directory (`""` is the bundle directory itself).
    pub directories: Vec<String>,
}

/// Extract `tarball` into the store and record it.
///
/// `tarball` must already be on disk: the digest is checked against the bytes in
/// the file, which are the bytes that get unpacked. Downloads should go through
/// [`crate::download::download`], which writes and verifies in the same way.
///
/// This is [`install_with`] under the default signature policy, which verifies a
/// signature when the index carries one and does not insist on one. The CLI's
/// `--require-signature` is the stricter policy, and it is a parameter rather
/// than a flag inside this crate so a test can prove both.
pub fn install(store: &Store, bundle: &Bundle, tarball: &Path) -> Result<Installed> {
    install_with(store, bundle, tarball, &SignaturePolicy::default())
}

/// [`install`] with an explicit signature policy.
pub fn install_with(
    store: &Store,
    bundle: &Bundle,
    tarball: &Path,
    policy: &SignaturePolicy<'_>,
) -> Result<Installed> {
    validate_bundle(bundle)?;
    store.ensure_absent(&bundle.name)?;
    store.ensure_no_stray_directory(&bundle.name)?;

    let prepared = prepare_install(store, bundle, tarball, policy)?;
    let target = store.bundle_dir(&bundle.name);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    if let Err(err) = move_into_place(&prepared.staging, &target) {
        let _ = fs::remove_dir_all(&prepared.staging);
        return Err(invalid_with(
            ERR_UNSAFE_PATH,
            format!(
                "cannot move the extracted bundle to {}: {err}",
                target.display()
            ),
        ));
    }

    // Record it. A failed record write is undone: files nobody recorded are
    // files nobody can uninstall, and leaving them is worse than failing.
    let record = record_for(bundle, prepared.signed_by.clone(), &prepared.unpacked);
    let mut set = store.load()?;
    set.put(record);
    if let Err(err) = store.save(&set) {
        let _ = fs::remove_dir_all(&target);
        return Err(err);
    }

    Ok(Installed {
        name: bundle.name.clone(),
        version: bundle.version.clone(),
        path: target,
        signed_by: prepared.signed_by,
        files: prepared
            .unpacked
            .into_iter()
            .map(|file| file.path)
            .collect(),
    })
}

/// Install `bundle`, replacing an existing installation of the same name as a
/// single transaction.
///
/// The old version is verified untouched before anything moves, the new
/// tarball is verified and fully extracted before the old directory is moved
/// aside, and a failure moving or recording the new version restores the old
/// directory and leaves the record unchanged. The caller never loses a working
/// installation because the replacement failed partway.
pub fn replace_with(
    store: &Store,
    bundle: &Bundle,
    tarball: &Path,
    policy: &SignaturePolicy<'_>,
) -> Result<Replaced> {
    validate_bundle(bundle)?;
    let set = store.load()?;
    let existing = set.find(&bundle.name).cloned();
    match &existing {
        None => store.ensure_no_stray_directory(&bundle.name)?,
        Some(record) => {
            let dir = store.bundle_dir(&bundle.name);
            if dir.exists() {
                verify_installed(&dir, record, &bundle.name)?;
            }
        }
    }

    let prepared = prepare_install(store, bundle, tarball, policy)?;
    let target = store.bundle_dir(&bundle.name);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }

    // Move the old directory aside instead of deleting it: until the new
    // record is on disk, the backup is the only working copy of the old
    // version. It lives under `.staging`, which no loader scans.
    let backup = if target.exists() {
        let backup = fresh_staging_slot(store, &format!("{}-previous", bundle.name))?;
        if let Err(err) = move_into_place(&target, &backup) {
            let _ = fs::remove_dir_all(&prepared.staging);
            return Err(invalid_with(
                ERR_UNSAFE_PATH,
                format!(
                    "cannot move the installed bundle at {} aside: {err}",
                    target.display()
                ),
            ));
        }
        Some(backup)
    } else {
        None
    };

    if let Err(err) = move_into_place(&prepared.staging, &target) {
        let _ = fs::remove_dir_all(&prepared.staging);
        restore_backup(backup.as_deref(), &target);
        return Err(invalid_with(
            ERR_UNSAFE_PATH,
            format!(
                "cannot move the extracted bundle to {}: {err}",
                target.display()
            ),
        ));
    }

    let record = record_for(bundle, prepared.signed_by.clone(), &prepared.unpacked);
    let mut updated = match store.load() {
        Ok(set) => set,
        Err(err) => {
            let _ = fs::remove_dir_all(&target);
            restore_backup(backup.as_deref(), &target);
            return Err(err);
        }
    };
    updated.put(record);
    if let Err(err) = store.save(&updated) {
        let _ = fs::remove_dir_all(&target);
        restore_backup(backup.as_deref(), &target);
        return Err(err);
    }
    if let Some(previous) = &existing {
        match backup {
            // Keep the displaced version and its record as the rollback
            // snapshot. A failure here must not fail the replacement that
            // already succeeded: the snapshot is an extra, not the install.
            Some(backup) => {
                let _ = keep_previous(store, &bundle.name, &backup, previous, &bundle.version);
            }
            // A record existed but its directory did not: there is nothing to
            // roll back to, so drop a stale snapshot rather than offer it.
            None => {
                let _ = fs::remove_dir_all(store.previous_dir(&bundle.name));
            }
        }
    } else {
        // A fresh install replaces nothing; a snapshot left from an earlier
        // install of the same name would not belong to this one.
        if let Some(backup) = backup {
            let _ = fs::remove_dir_all(&backup);
        }
        let _ = fs::remove_dir_all(store.previous_dir(&bundle.name));
    }

    Ok(Replaced {
        installed: Installed {
            name: bundle.name.clone(),
            version: bundle.version.clone(),
            path: target,
            signed_by: prepared.signed_by,
            files: prepared
                .unpacked
                .into_iter()
                .map(|file| file.path)
                .collect(),
        },
        replaced_version: existing.map(|record| record.version),
    })
}

/// How many displaced versions are kept per bundle for rollback.
pub const MAX_PREVIOUS_SNAPSHOTS: usize = 5;

/// One snapshot a rollback can restore, with its stable id in the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub id: String,
    pub snapshot: PreviousInstall,
}

fn read_snapshot(path: &Path, name: &str) -> Result<PreviousInstall> {
    let bytes = fs::read(path)?;
    let snapshot: PreviousInstall = serde_json::from_slice(&bytes).map_err(|err| {
        invalid_with(
            ERR_RECORD_CORRUPT,
            format!("{} is not a previous-version record: {err}", path.display()),
        )
    })?;
    let mut set = InstalledSet {
        version: RECORD_VERSION,
        bundles: vec![snapshot.record.clone()],
    };
    set.validate()?;
    if snapshot.record.name != name {
        return Err(invalid_with(
            ERR_RECORD_CORRUPT,
            format!(
                "{} records {:?}, not {name:?}",
                path.display(),
                snapshot.record.name
            ),
        ));
    }
    Ok(snapshot)
}

/// Snapshots oldest first, each with the directory that holds `record.json` and `bundle/`.
///
/// The flat `record.json`+`bundle` layout written by one-stop builds is read as
/// id `0000`, older than every numbered snapshot under `snapshots/`.
fn raw_history(store: &Store, name: &str) -> Result<Vec<(String, PathBuf, PreviousInstall)>> {
    let root = store.previous_dir(name);
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    let legacy_record = root.join("record.json");
    if legacy_record.is_file() && root.join("bundle").exists() {
        entries.push((
            "0000".to_string(),
            root.clone(),
            read_snapshot(&legacy_record, name)?,
        ));
    }
    let snaps = root.join("snapshots");
    if snaps.is_dir() {
        let mut dirs: Vec<(String, PathBuf)> = fs::read_dir(&snaps)?
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| {
                let id = entry.file_name().to_string_lossy().into_owned();
                id.chars()
                    .all(|c| c.is_ascii_digit())
                    .then(|| (id, entry.path()))
            })
            .filter(|(_, path)| path.join("record.json").is_file())
            .collect();
        dirs.sort_by(|a, b| a.0.cmp(&b.0));
        for (id, dir) in dirs {
            let snapshot = read_snapshot(&dir.join("record.json"), name)?;
            entries.push((id, dir, snapshot));
        }
    }
    Ok(entries)
}

fn remove_snapshot_dir(root: &Path, id: &str, dir: &Path) {
    if id == "0000" && dir == root {
        let _ = fs::remove_dir_all(root.join("bundle"));
        let _ = fs::remove_file(root.join("record.json"));
    } else {
        let _ = fs::remove_dir_all(dir);
    }
    let snaps = root.join("snapshots");
    if snaps.is_dir()
        && fs::read_dir(&snaps)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false)
    {
        let _ = fs::remove_dir(&snaps);
    }
    let root_empty = fs::read_dir(root)
        .map(|mut it| it.next().is_none())
        .unwrap_or(false);
    if root_empty {
        let _ = fs::remove_dir(root);
    }
}

fn prune_snapshots(store: &Store, name: &str, keep: usize) {
    let Ok(mut entries) = raw_history(store, name) else {
        return;
    };
    if entries.len() <= keep {
        return;
    }
    let root = store.previous_dir(name);
    let drop_count = entries.len() - keep;
    for (id, dir, _) in entries.drain(..drop_count).collect::<Vec<_>>() {
        remove_snapshot_dir(&root, &id, &dir);
    }
}

/// Every snapshot kept for `name`, newest first.
pub fn history_of(store: &Store, name: &str) -> Result<Vec<SnapshotEntry>> {
    let mut entries = raw_history(store, name)?;
    entries.reverse();
    Ok(entries
        .into_iter()
        .map(|(id, _, snapshot)| SnapshotEntry { id, snapshot })
        .collect())
}

/// Keep `backup` under `<root>/.previous/<name>/snapshots/<id>/`.
///
/// Older snapshots are kept up to [`MAX_PREVIOUS_SNAPSHOTS`]: a sequence of
/// replacements can be rolled back step by step instead of only undoing the last
/// one. On any failure the partial snapshot is removed and the backup directory
/// is left for the caller to drop.
fn keep_previous(
    store: &Store,
    name: &str,
    backup: &Path,
    previous: &InstalledRecord,
    replaced_by: &str,
) -> Result<()> {
    let root = store.previous_dir(name);
    let snaps = root.join("snapshots");
    fs::create_dir_all(&snaps)?;
    let entries = raw_history(store, name)?;
    let next = entries
        .iter()
        .filter_map(|(id, _, _)| id.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    let id = format!("{next:04}");
    let dir = snaps.join(&id);
    if let Err(err) = fs::create_dir_all(&dir) {
        return Err(invalid_with(
            ERR_UNSAFE_PATH,
            format!("cannot create {}: {err}", dir.display()),
        ));
    }
    let snapshot = PreviousInstall {
        record: previous.clone(),
        replaced_at: now_rfc3339(),
        replaced_by: replaced_by.to_string(),
    };
    let bundle = dir.join("bundle");
    if let Err(err) = move_into_place(backup, &bundle) {
        let _ = fs::remove_dir_all(&dir);
        return Err(invalid_with(
            ERR_UNSAFE_PATH,
            format!("cannot keep the previous version of {name}: {err}"),
        ));
    }
    let encoded = match serde_json::to_vec_pretty(&snapshot) {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = fs::remove_dir_all(&dir);
            return Err(invalid_with(
                ERR_RECORD_CORRUPT,
                format!("cannot encode the previous record for {name}: {err}"),
            ));
        }
    };
    let record_path = dir.join("record.json");
    if let Err(err) = fs::write(&record_path, encoded) {
        let _ = fs::remove_dir_all(&dir);
        return Err(invalid_with(
            ERR_RECORD_CORRUPT,
            format!("cannot write {}: {err}", record_path.display()),
        ));
    }
    prune_snapshots(store, name, MAX_PREVIOUS_SNAPSHOTS);
    Ok(())
}

/// Read the most recent snapshot kept for `name`, if any.
pub fn previous_of(store: &Store, name: &str) -> Result<Option<PreviousInstall>> {
    Ok(history_of(store, name)?
        .into_iter()
        .next()
        .map(|e| e.snapshot))
}

/// Put the most recent previous version of `name` back.
pub fn rollback(store: &Store, name: &str) -> Result<RolledBack> {
    rollback_to(store, name, None)
}

/// Put a specific snapshot (or the newest when `snapshot_id` is `None` or empty)
/// back. Snapshots taken after the chosen one are discarded with the displaced
/// install; older snapshots remain available for further rollbacks.
pub fn rollback_to(store: &Store, name: &str, snapshot_id: Option<&str>) -> Result<RolledBack> {
    if !is_safe_name(name) {
        return Err(refuse_with(
            crate::error::ERR_BUNDLE_NAME,
            format!("{name:?} is not a directory name"),
        ));
    }
    let mut set = store.load()?;
    let current = set
        .find(name)
        .cloned()
        .ok_or_else(|| not_found_with(ERR_NOT_INSTALLED, format!("{name:?} is not installed")))?;
    let entries = raw_history(store, name)?;
    let (target_index, target_id, target_dir, previous) = match snapshot_id.map(str::trim) {
        Some(want) if !want.is_empty() => {
            let index = entries
                .iter()
                .position(|(id, _, _)| id == want)
                .ok_or_else(|| {
                    not_found_with(
                        ERR_NO_PREVIOUS,
                        format!("{name:?} has no previous snapshot named {want:?}"),
                    )
                })?;
            let (id, dir, snapshot) = entries[index].clone();
            (index, id, dir, snapshot)
        }
        _ => {
            let Some(index) = entries.len().checked_sub(1) else {
                return Err(not_found_with(
                    ERR_NO_PREVIOUS,
                    format!("{name:?} has no previous version to roll back to"),
                ));
            };
            let (id, dir, snapshot) = entries[index].clone();
            (index, id, dir, snapshot)
        }
    };
    let prev_bundle = target_dir.join("bundle");
    verify_installed(&prev_bundle, &previous.record, name)?;
    let target = store.bundle_dir(name);
    if target.exists() {
        verify_installed(&target, &current, name)?;
    }

    // Move the current directory aside, put the snapshot in its place, and put
    // the previous record back. Every failure restores both directories.
    let aside = if target.exists() {
        let slot = fresh_staging_slot(store, &format!("{name}-rollback"))?;
        if let Err(err) = move_into_place(&target, &slot) {
            return Err(invalid_with(
                ERR_UNSAFE_PATH,
                format!(
                    "cannot move the installed bundle at {} aside: {err}",
                    target.display()
                ),
            ));
        }
        Some(slot)
    } else {
        None
    };
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    if let Err(err) = move_into_place(&prev_bundle, &target) {
        restore_backup(aside.as_deref(), &target);
        return Err(invalid_with(
            ERR_UNSAFE_PATH,
            format!(
                "cannot move the previous version back to {}: {err}",
                target.display()
            ),
        ));
    }
    let restored = previous.record;
    set.put(restored.clone());
    if let Err(err) = store.save(&set) {
        let _ = move_into_place(&target, &prev_bundle);
        restore_backup(aside.as_deref(), &target);
        return Err(err);
    }
    let root = store.previous_dir(name);
    for (id, dir, _) in &entries[target_index..] {
        remove_snapshot_dir(&root, id, dir);
    }
    let _ = target_id;
    if let Some(slot) = aside {
        let _ = fs::remove_dir_all(&slot);
    }
    Ok(RolledBack {
        name: restored.name.clone(),
        version: restored.version.clone(),
        displaced_version: current.version,
        path: target,
        signed_by: restored.signed_by.clone(),
        files: restored.paths().into_iter().map(str::to_string).collect(),
    })
}

/// Remember which index URL an installed bundle came from.
///
/// Source is informational metadata: the record is already on disk and stays
/// valid without it, so an empty URL is a no-op and the caller may treat a
/// failure as a note rather than an install failure.
pub fn record_source(store: &Store, name: &str, source: &str) -> Result<()> {
    let source = source.trim();
    if source.is_empty() {
        return Ok(());
    }
    let mut set = store.load()?;
    let record = set
        .bundles
        .iter_mut()
        .find(|record| record.name == name)
        .ok_or_else(|| not_found_with(ERR_NOT_INSTALLED, format!("{name:?} is not installed")))?;
    record.source = Some(source.to_string());
    store.save(&set)
}

fn validate_bundle(bundle: &Bundle) -> Result<()> {
    // The index validated these, but a `Bundle` can also be built by hand (the
    // CLI, a mirror, a test). A name becomes a directory and a version becomes a
    // corner of the record, so both are re-checked where they are used.
    if !is_safe_name(&bundle.name) {
        return Err(refuse_with(
            crate::error::ERR_BUNDLE_NAME,
            format!("{:?} is not a directory name", bundle.name),
        ));
    }
    if !is_safe_version(&bundle.version) {
        return Err(refuse_with(
            crate::error::ERR_BUNDLE_VERSION,
            format!("{:?} is not a plain version", bundle.version),
        ));
    }
    if let Some(kind) = &bundle.kind {
        if !KNOWN_KINDS.contains(&kind.as_str()) {
            return Err(refuse_with(
                ERR_BUNDLE_KIND,
                format!(
                    "{kind:?} is not one of {}; declare a known kind or leave it absent",
                    KNOWN_KINDS.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

struct Prepared {
    signed_by: Option<String>,
    staging: PathBuf,
    unpacked: Vec<Unpacked>,
}

fn prepare_install(
    store: &Store,
    bundle: &Bundle,
    tarball: &Path,
    policy: &SignaturePolicy<'_>,
) -> Result<Prepared> {
    // 0. Who says these bytes are the publisher's? Before the download is even
    // read: authenticity is a question about the index, and answering it after
    // unpacking would mean answering it too late.
    let signed_by = crate::signature::enforce(bundle, policy)?;

    // 1. The bytes, before anything is extracted.
    crate::download::verify_file(tarball, bundle)?;
    let compressed = fs::read(tarball)?;
    let payload = if is_gzip(&compressed) {
        gunzip(&compressed)?
    } else {
        compressed
    };
    let archive = parse_tar(&payload)?;
    if archive.file_count() == 0 {
        return Err(refuse_with(
            ERR_EMPTY_BUNDLE,
            format!("{} {} has no files", bundle.name, bundle.version),
        ));
    }
    // A bundle's kind names the discovery rule that finds it after install: a
    // skill is a directory with `SKILL.md`, a workbench one with
    // `WORKBENCH.md`. An archive that declares one of those kinds without its
    // marker file would land as a directory no loader ever scans, so it is
    // refused while nothing has been unpacked. Plugins are left to the plugin
    // host, which already reads the manifest and reports a bad one itself.
    if let Some(marker) = kind_marker(bundle.kind.as_deref()) {
        if !archive.has_file(marker) {
            return Err(refuse_with(
                ERR_BUNDLE_KIND,
                format!(
                    "{} {} is declared {:?} but its tarball has no {marker} at the root",
                    bundle.name,
                    bundle.version,
                    bundle.kind.as_deref().unwrap_or_default()
                ),
            ));
        }
    }

    // 2. Extract aside. The staging name carries the process id so two installs
    // in the same root cannot collide; it is removed by both the success and the
    // failure path, so a leftover one is a crash, not a normal state.
    let staging = fresh_staging(store, &bundle.name)?;
    let unpacked = match unpack(&archive, &staging) {
        Ok(unpacked) => unpacked,
        Err(err) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(err);
        }
    };
    Ok(Prepared {
        signed_by,
        staging,
        unpacked,
    })
}

fn record_for(
    bundle: &Bundle,
    signed_by: Option<String>,
    unpacked: &[Unpacked],
) -> InstalledRecord {
    let non_empty = |text: &str| {
        if text.trim().is_empty() {
            None
        } else {
            Some(text.to_string())
        }
    };
    InstalledRecord {
        name: bundle.name.clone(),
        version: bundle.version.clone(),
        sha256: bundle.sha256.clone(),
        installed_at: now_rfc3339(),
        signed_by,
        description: non_empty(&bundle.description),
        author: bundle.author.clone(),
        homepage: bundle.homepage.clone(),
        kind: Some(bundle.kind.clone().unwrap_or_else(|| "plugin".to_string())),
        source: None,
        files: unpacked
            .iter()
            .map(|file| InstalledFile {
                path: file.path.clone(),
                sha256: file.sha256.clone(),
            })
            .collect(),
    }
}

fn restore_backup(backup: Option<&Path>, target: &Path) {
    if let Some(backup) = backup {
        let _ = move_into_place(backup, target);
    }
}

/// The root file a bundle of this kind must carry, when the kind promises one.
fn kind_marker(kind: Option<&str>) -> Option<&'static str> {
    match kind {
        Some("skill") => Some("SKILL.md"),
        Some("workbench") => Some("WORKBENCH.md"),
        _ => None,
    }
}

/// Download-free convenience: install the bytes of a tarball already in memory.
///
/// The bytes are written to a staging file first so that the digest is checked
/// with [`crate::download::verify_file`] against a file, exactly as an install
/// from disk is — one code path, one verification.
pub fn install_bytes(store: &Store, bundle: &Bundle, tarball: &[u8]) -> Result<Installed> {
    let staging = fresh_staging(store, &bundle.name)?;
    fs::create_dir_all(&staging)?;
    let path = staging.join("bundle.tar");
    fs::write(&path, tarball)?;
    let result = install(store, bundle, &path);
    // `install` creates its own staging directory; this one only held the copy.
    let _ = fs::remove_dir_all(&staging);
    result
}

/// A staging directory that does not exist yet.
fn fresh_staging(store: &Store, name: &str) -> Result<PathBuf> {
    let candidate = fresh_staging_slot(store, name)?;
    fs::create_dir_all(&candidate)?;
    Ok(candidate)
}

/// A free path under `<root>/.staging`, without creating it.
fn fresh_staging_slot(store: &Store, name: &str) -> Result<PathBuf> {
    fs::create_dir_all(store.staging_dir())?;
    let base = store
        .staging_dir()
        .join(format!("{}-{}", name, std::process::id()));
    let mut candidate = base.clone();
    let mut attempt = 0;
    while candidate.exists() {
        attempt += 1;
        if attempt > 1000 {
            return Err(conflict_with(
                ERR_EMPTY_BUNDLE,
                format!("cannot find a free staging name for {name}"),
            ));
        }
        candidate = base.with_extension(attempt.to_string());
    }
    Ok(candidate)
}

/// Move a fully extracted staging directory into `target`.
///
/// On Windows a directory cannot be renamed while any file inside it is open.
/// A freshly unpacked tree is exactly the shape an antivirus scanner or the
/// search indexer opens for a moment; `ERROR_ACCESS_DENIED` from that race is
/// transient and the install is still correct. Retry with backoff; a real ACL
/// problem still fails, after about two and a half seconds, with the same error.
fn move_into_place(staging: &Path, target: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        retry_permission_denied(|| fs::rename(staging, target))
    }
    #[cfg(not(windows))]
    {
        fs::rename(staging, target)
    }
}

/// Retry `op` while the OS reports a transient `PermissionDenied`.
///
/// Eight attempts with a 20ms doubling delay: 20+40+80+160+320+640+1280ms.
/// The last error is returned unchanged, so a genuine permissions problem is
/// not hidden behind a different error kind.
#[cfg(any(windows, test))]
fn retry_permission_denied<T>(mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    const ATTEMPTS: usize = 8;
    let mut delay = Duration::from_millis(20);
    for attempt in 0..ATTEMPTS {
        match op() {
            Ok(value) => return Ok(value),
            Err(err) if err.kind() == ErrorKind::PermissionDenied && attempt + 1 < ATTEMPTS => {
                std::thread::sleep(delay);
                delay *= 2;
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!("the last attempt returns its error")
}

/// Delete exactly what one install recorded, after proving nothing changed.
///
/// Refusals, all before a single unlink:
///   * the bundle is not recorded — [`ERR_NOT_INSTALLED`];
///   * the directory holds a file the record does not list — [`ERR_EXTRA_FILES`];
///     deleting the directory would destroy it;
///   * a recorded file's digest changed, or the file is gone — [`ERR_FILE_MODIFIED`]
///     naming the path.
pub fn uninstall(store: &Store, name: &str) -> Result<Removed> {
    let mut set = store.load()?;
    let record = match set.find(name) {
        Some(record) => record.clone(),
        None => {
            return Err(not_found_with(
                ERR_NOT_INSTALLED,
                format!("{name:?} is not in {}", store.record_path().display()),
            ))
        }
    };

    let dir = store.bundle_dir(name);
    if !dir.exists() {
        // The directory is gone, so there is nothing to lose and nothing to
        // check. Dropping the record is the only sane outcome: keeping it would
        // make `list` claim a bundle that does not exist, forever.
        set.remove(name);
        store.save(&set)?;
        let _ = fs::remove_dir_all(store.previous_dir(name));
        return Ok(Removed {
            name: record.name,
            version: record.version,
            files: Vec::new(),
            directories: Vec::new(),
        });
    }

    // Everything the record should own, and everything that is actually there.
    verify_installed(&dir, &record, name)?;

    // Delete the files, then only the directories that are now empty.
    let mut removed = Vec::with_capacity(record.files.len());
    for file in &record.files {
        let path = join_relative(&dir, &file.path)?;
        fs::remove_file(&path)?;
        removed.push(file.path.clone());
    }
    let mut directories = Vec::new();
    for relative in empty_dirs_deepest_first(&dir)? {
        fs::remove_dir(dir.join(&relative))?;
        directories.push(relative);
    }
    if dir.exists() {
        fs::remove_dir(&dir)?;
        directories.push(String::new());
    }

    set.remove(name);
    store.save(&set)?;
    let _ = fs::remove_dir_all(store.previous_dir(name));
    Ok(Removed {
        name: record.name,
        version: record.version,
        files: removed,
        directories,
    })
}

/// Prove that `dir` still holds exactly the files `record` owns, byte for byte.
///
/// Both uninstall and replacement run this before touching anything: a user edit
/// or an extra file is data the record does not own, so neither deleting nor
/// replacing may proceed.
fn verify_installed(dir: &Path, record: &InstalledRecord, name: &str) -> Result<()> {
    let recorded: BTreeSet<&str> = record.files.iter().map(|file| file.path.as_str()).collect();
    let present = walk_files(dir)?;
    for path in &present {
        if !recorded.contains(path.as_str()) {
            return Err(conflict_with(
                ERR_EXTRA_FILES,
                format!(
                    "{} is not in the record for {name}; move it away or reinstall before replacing or uninstalling",
                    dir.join(path).display()
                ),
            ));
        }
    }

    // Prove every file is intact before moving or deleting any of them.
    for file in &record.files {
        let path = join_relative(dir, &file.path)?;
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(conflict_with(
                    ERR_FILE_MODIFIED,
                    format!("{} is recorded but is missing", path.display()),
                ))
            }
            Err(err) => return Err(err.into()),
        };
        if meta.file_type().is_symlink() {
            return Err(conflict_with(
                ERR_FILE_MODIFIED,
                format!("{} was replaced by a symbolic link", path.display()),
            ));
        }
        let actual = digest_of_file(&path)?;
        if actual != file.sha256 {
            return Err(conflict_with(
                ERR_FILE_MODIFIED,
                format!(
                    "{} changed since it was installed (recorded {}, now {actual}); \
                     refusing to replace or delete it",
                    path.display(),
                    file.sha256
                ),
            ));
        }
    }
    Ok(())
}

/// Every installed bundle, sorted by name.
pub fn list(store: &Store) -> Result<Vec<InstalledRecord>> {
    store.list()
}

/// Which recorded files no longer hold the bytes they were installed with.
///
/// Empty means the bundle is intact. This is the read-only half of the rule that
/// [`uninstall`] enforces destructively, exposed so a `market list --verify` can
/// report damage without touching anything.
pub fn modified_files(store: &Store, name: &str) -> Result<Vec<String>> {
    let set = store.load()?;
    let record = set
        .find(name)
        .ok_or_else(|| not_found_with(ERR_NOT_INSTALLED, format!("{name:?} is not installed")))?;
    let dir = store.bundle_dir(name);
    let mut changed = Vec::new();
    for file in &record.files {
        let path = join_relative(&dir, &file.path)?;
        match fs::read(&path) {
            Ok(bytes) => {
                if sha256_hex(&bytes) != file.sha256 {
                    changed.push(file.path.clone());
                }
            }
            Err(_) => changed.push(file.path.clone()),
        }
    }
    Ok(changed)
}

/// Join a recorded relative path onto a base, refusing anything that escapes.
///
/// The record was validated on load, so this cannot fail on a record this crate
/// wrote. It is here because `uninstall` deletes what it returns: the check costs
/// nothing and the failure mode of trusting it is deleting a stranger's file.
fn join_relative(base: &Path, relative: &str) -> Result<PathBuf> {
    if !crate::store::is_safe_relative_path(relative) {
        return Err(refuse_with(
            ERR_UNSAFE_PATH,
            format!(
                "{relative:?} is not a safe relative path under {}",
                base.display()
            ),
        ));
    }
    Ok(base.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR)))
}

/// Every regular file under `dir`, relative and `/`-separated, sorted.
fn walk_files(dir: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    walk(dir, "", &mut out)?;
    out.sort();
    Ok(out)
}

fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let meta = fs::symlink_metadata(entry.path())?;
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            // A link is neither a recorded file nor a directory to descend into.
            // Counting it as extra is the safe answer: uninstall then refuses
            // rather than deleting the link's target.
            out.push(relative);
        } else if file_type.is_dir() {
            walk(&entry.path(), &relative, out)?;
        } else {
            out.push(relative);
        }
    }
    Ok(())
}

/// Every directory under `dir` (not including `dir`), deepest first.
fn empty_dirs_deepest_first(dir: &Path) -> Result<Vec<String>> {
    let mut dirs = Vec::new();
    collect_dirs(dir, "", &mut dirs)?;
    // Deepest first, so a child is empty by the time its parent is considered.
    dirs.sort_by(|left, right| {
        right
            .matches('/')
            .count()
            .cmp(&left.matches('/').count())
            .then_with(|| right.cmp(left))
    });
    Ok(dirs)
}

fn collect_dirs(dir: &Path, prefix: &str, out: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        if !meta.file_type().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        collect_dirs(&entry.path(), &relative, out)?;
        out.push(relative);
    }
    Ok(())
}

/// Unpack a tarball into `dest` without installing it. Used by tests and by a
/// `market inspect` that only wants to look.
pub fn extract_to(tarball: &[u8], dest: &Path) -> Result<Vec<Unpacked>> {
    let payload = if is_gzip(tarball) {
        gunzip(tarball)?
    } else {
        tarball.to_vec()
    };
    let archive = parse_tar(&payload)?;
    unpack(&archive, dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tar::fixture::archive as build_tar;

    fn scratch(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "agent-market-install-{}-{label}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch");
        path
    }

    fn tarball(files: &[(&str, &[u8])]) -> Vec<u8> {
        let entries: Vec<(&str, bool, &[u8])> = files
            .iter()
            .map(|(path, data)| (*path, false, *data))
            .collect();
        build_tar(&entries)
    }

    fn bundle_for(name: &str, version: &str, bytes: &[u8]) -> Bundle {
        Bundle {
            name: name.to_string(),
            version: version.to_string(),
            description: "a test bundle".to_string(),
            author: None,
            keywords: None,
            homepage: None,
            tarball: format!("https://example.invalid/{name}-{version}.tar"),
            sha256: sha256_hex(bytes),
            size: bytes.len() as u64,
            engines: None,
            os: None,
            arch: None,
            signature: None,
            kind: None,
        }
    }

    /// Write a tarball to disk and return its path.
    fn write_tarball(dir: &Path, bytes: &[u8]) -> PathBuf {
        let path = dir.join("bundle.tar");
        fs::write(&path, bytes).expect("write tarball");
        path
    }

    /// Every file under `root` with its digest, so "byte-identical" is a claim
    /// about content and not only about names.
    fn snapshot(root: &Path) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if !root.exists() {
            return out;
        }
        fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, String)>) {
            let mut entries: Vec<_> = fs::read_dir(dir)
                .expect("read dir")
                .map(|entry| entry.expect("entry"))
                .collect();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let path = entry.path();
                let relative = path
                    .strip_prefix(base)
                    .expect("under base")
                    .to_string_lossy()
                    .replace('\\', "/");
                if path.is_dir() {
                    out.push((format!("{relative}/"), String::new()));
                    walk(&path, base, out);
                } else {
                    out.push((relative, digest_of_file(&path).expect("digest")));
                }
            }
        }
        walk(root, root, &mut out);
        out
    }

    #[test]
    fn an_install_writes_the_files_and_the_record() {
        let root = scratch("ok");
        let store = Store::new(&root);
        let bytes = tarball(&[("plugin.json", b"{\"a\":1}"), ("lib/util.js", b"x=1")]);
        let path = write_tarball(&root, &bytes);
        let bundle = bundle_for("alpha", "1.0.0", &bytes);

        let installed = install(&store, &bundle, &path).expect("install");
        assert_eq!(installed.name, "alpha");
        assert_eq!(installed.version, "1.0.0");
        assert_eq!(installed.files, vec!["plugin.json", "lib/util.js"]);
        assert_eq!(
            fs::read(store.bundle_dir("alpha").join("lib/util.js")).expect("read"),
            b"x=1".to_vec()
        );

        let records = list(&store).expect("list");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].name, "alpha");
        assert_eq!(records[0].version, "1.0.0");
        assert_eq!(records[0].sha256, bundle.sha256);
        assert_eq!(records[0].paths(), vec!["plugin.json", "lib/util.js"]);
        assert!(records[0].installed_at.ends_with('Z'));
        assert!(store.staging_dir().exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_declared_skill_or_workbench_must_carry_its_marker_file() {
        let root = scratch("kind-marker");
        let store = Store::new(&root);
        // A tarball with only a plugin manifest, declared as a skill: refused
        // before staging, naming the missing marker.
        let bytes = tarball(&[("plugin.json", b"{}")]);
        let path = write_tarball(&root, &bytes);
        let mut bundle = bundle_for("alpha", "1.0.0", &bytes);
        bundle.kind = Some("skill".to_string());
        let err = install(&store, &bundle, &path).unwrap_err();
        assert!(err.to_string().starts_with(ERR_BUNDLE_KIND), "{err}");
        assert!(err.to_string().contains("SKILL.md"), "{err}");
        assert!(!store.bundle_dir("alpha").exists());

        // With the marker present the same declaration installs.
        let bytes = tarball(&[("SKILL.md", b"---\nname: alpha\n---\n")]);
        let path = write_tarball(&root, &bytes);
        let mut bundle = bundle_for("alpha", "1.0.0", &bytes);
        bundle.kind = Some("skill".to_string());
        let installed = install(&store, &bundle, &path).expect("skill installs");
        assert_eq!(installed.files, vec!["SKILL.md"]);

        // A hand-built bundle with a kind this build does not know is refused.
        let mut unknown = bundle_for("beta", "1.0.0", &bytes);
        unknown.kind = Some("theme".to_string());
        let err = install(&store, &unknown, &path).unwrap_err();
        assert!(err.to_string().starts_with(ERR_BUNDLE_KIND), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_tampered_tarball_is_refused_and_nothing_is_written() {
        let root = scratch("tampered");
        let store = Store::new(&root);
        let bytes = tarball(&[("plugin.json", b"{\"trusted\":true}")]);
        let bundle = bundle_for("alpha", "1.0.0", &bytes);
        // The index says one thing; the bytes on disk say another, one byte apart.
        let mut tampered = bytes.clone();
        let position = tampered.len() - 512 - 1;
        tampered[position] ^= 0x01;
        let path = write_tarball(&root, &tampered);

        let err = install(&store, &bundle, &path).unwrap_err();
        assert!(
            err.to_string()
                .starts_with(crate::error::ERR_CHECKSUM_MISMATCH),
            "{err}"
        );
        assert!(!store.bundle_dir("alpha").exists());
        // A refusal that never reached the unpack leaves no staging directory at
        // all; one that did must leave it empty. Both are "nothing to clean up".
        let empty = fs::read_dir(store.staging_dir())
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(true);
        assert!(empty, "a refused install left staging files behind");
        assert!(list(&store).expect("list").is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_install_leaves_the_root_byte_identical() {
        let root = scratch("atomic");
        let store = Store::new(&root);
        let good = tarball(&[("plugin.json", b"{}")]);
        let good_path = write_tarball(&root, &good);
        install(&store, &bundle_for("first", "1.0.0", &good), &good_path)
            .expect("install the first bundle");

        // A tarball whose second entry is truncated: the parse succeeds for the
        // first entry and fails for the second, which is the partial-extraction
        // case an install must not leak.
        //
        // It is written *before* the baseline snapshot, because the snapshot is
        // of the whole root: a fixture file created in between would show up as
        // "the failed install changed the root" and the assertion would be
        // testing this test's own scaffolding.
        let mut truncated = tarball(&[("a.txt", b"aaaa"), ("b.txt", b"bbbb")]);
        truncated.truncate(512 + 4 + 512);
        let bad_bundle = bundle_for("second", "2.0.0", &truncated);
        let bad_path = root.join("bad.tar");
        fs::write(&bad_path, &truncated).expect("write");

        let before = snapshot(&root);
        let err = install(&store, &bad_bundle, &bad_path).unwrap_err();
        assert!(err.to_string().contains("truncated"), "{err}");

        let after = snapshot(&root);
        assert_eq!(before, after, "a failed install changed the root");
        assert!(!store.bundle_dir("second").exists());
        assert!(list(&store).expect("list").len() == 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn installing_the_same_name_twice_is_refused_by_name() {
        let root = scratch("twice");
        let store = Store::new(&root);
        let bytes = tarball(&[("a.txt", b"a")]);
        let path = write_tarball(&root, &bytes);
        install(&store, &bundle_for("alpha", "1.0.0", &bytes), &path).expect("install");
        let err = install(&store, &bundle_for("alpha", "2.0.0", &bytes), &path).unwrap_err();
        assert!(
            err.to_string()
                .starts_with(crate::error::ERR_ALREADY_INSTALLED),
            "{err}"
        );
        assert_eq!(list(&store).expect("list")[0].version, "1.0.0");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_stray_bundle_directory_blocks_the_install() {
        let root = scratch("stray");
        let store = Store::new(&root);
        fs::create_dir_all(store.bundle_dir("alpha")).expect("create");
        let bytes = tarball(&[("a.txt", b"a")]);
        let path = write_tarball(&root, &bytes);
        let err = install(&store, &bundle_for("alpha", "1.0.0", &bytes), &path).unwrap_err();
        assert!(
            err.to_string().starts_with(crate::error::ERR_TARGET_EXISTS),
            "{err}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_uninstall_removes_the_files_and_the_record() {
        let root = scratch("uninstall");
        let store = Store::new(&root);
        let bytes = tarball(&[
            ("plugin.json", b"{}"),
            ("lib/util.js", b"x"),
            ("lib/deep/a.txt", b"a"),
        ]);
        let path = write_tarball(&root, &bytes);
        install(&store, &bundle_for("alpha", "1.0.0", &bytes), &path).expect("install");

        let removed = uninstall(&store, "alpha").expect("uninstall");
        assert_eq!(removed.files.len(), 3);
        assert!(!store.bundle_dir("alpha").exists());
        assert!(!store.bundle_dir("alpha").join("lib").exists());
        assert!(list(&store).expect("list").is_empty());
        assert!(store.record_path().exists());
        let text = fs::read_to_string(store.record_path()).expect("read");
        assert!(text.contains("\"bundles\": []"), "{text}");
        let _ = fs::remove_dir_all(&root);
    }

    /// The rule the brief calls out: a user's edit is not the market's to delete.
    #[test]
    fn an_uninstall_refuses_when_a_recorded_file_changed_and_names_it() {
        let root = scratch("tamper");
        let store = Store::new(&root);
        let bytes = tarball(&[("plugin.json", b"{}"), ("lib/util.js", b"x")]);
        let path = write_tarball(&root, &bytes);
        install(&store, &bundle_for("alpha", "1.0.0", &bytes), &path).expect("install");

        let edited = store.bundle_dir("alpha").join("lib/util.js");
        fs::write(&edited, b"x = 2 // the user's change").expect("edit");

        let err = uninstall(&store, "alpha").unwrap_err();
        assert!(
            err.to_string().starts_with(crate::error::ERR_FILE_MODIFIED),
            "{err}"
        );
        assert!(err.to_string().contains("util.js"), "{err}");
        // Nothing was deleted, including the file that did not change.
        assert!(store.bundle_dir("alpha").join("plugin.json").exists());
        assert!(edited.exists());
        assert_eq!(list(&store).expect("list").len(), 1);
        // And the read-only check agrees, without deleting anything.
        assert_eq!(
            modified_files(&store, "alpha").expect("modified"),
            vec!["lib/util.js"]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_uninstall_refuses_a_file_the_record_never_listed() {
        let root = scratch("extra");
        let store = Store::new(&root);
        let bytes = tarball(&[("plugin.json", b"{}")]);
        let path = write_tarball(&root, &bytes);
        install(&store, &bundle_for("alpha", "1.0.0", &bytes), &path).expect("install");
        fs::write(store.bundle_dir("alpha").join("notes.md"), b"mine").expect("write");

        let err = uninstall(&store, "alpha").unwrap_err();
        assert!(
            err.to_string().starts_with(crate::error::ERR_EXTRA_FILES),
            "{err}"
        );
        assert!(err.to_string().contains("notes.md"), "{err}");
        assert!(store.bundle_dir("alpha").join("plugin.json").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_uninstall_refuses_a_missing_recorded_file() {
        let root = scratch("missing");
        let store = Store::new(&root);
        let bytes = tarball(&[("plugin.json", b"{}"), ("gone.txt", b"g")]);
        let path = write_tarball(&root, &bytes);
        install(&store, &bundle_for("alpha", "1.0.0", &bytes), &path).expect("install");
        fs::remove_file(store.bundle_dir("alpha").join("gone.txt")).expect("remove");

        let err = uninstall(&store, "alpha").unwrap_err();
        assert!(
            err.to_string().starts_with(crate::error::ERR_FILE_MODIFIED),
            "{err}"
        );
        assert!(err.to_string().contains("is missing"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_uninstall_of_something_not_installed_is_not_found() {
        let root = scratch("absent");
        let store = Store::new(&root);
        let err = uninstall(&store, "alpha").unwrap_err();
        assert!(
            err.to_string().starts_with(crate::error::ERR_NOT_INSTALLED),
            "{err}"
        );
        assert_eq!(err.kind(), h_agent_core::ErrorKind::NotFound);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_uninstall_whose_directory_vanished_drops_the_record() {
        let root = scratch("vanished");
        let store = Store::new(&root);
        let bytes = tarball(&[("plugin.json", b"{}")]);
        let path = write_tarball(&root, &bytes);
        install(&store, &bundle_for("alpha", "1.0.0", &bytes), &path).expect("install");
        fs::remove_dir_all(store.bundle_dir("alpha")).expect("remove");

        let removed = uninstall(&store, "alpha").expect("uninstall");
        assert!(removed.files.is_empty());
        assert!(list(&store).expect("list").is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn installing_from_memory_writes_the_same_thing() {
        let root = scratch("bytes");
        let store = Store::new(&root);
        let bytes = tarball(&[("plugin.json", b"{}")]);
        let installed =
            install_bytes(&store, &bundle_for("alpha", "1.0.0", &bytes), &bytes).expect("install");
        assert_eq!(installed.files, vec!["plugin.json"]);
        assert_eq!(
            fs::read(store.bundle_dir("alpha").join("plugin.json")).expect("read"),
            b"{}".to_vec()
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_tarball_with_no_files_is_refused() {
        let root = scratch("empty");
        let store = Store::new(&root);
        let bytes = tarball(&[]);
        let path = write_tarball(&root, &bytes);
        let err = install(&store, &bundle_for("alpha", "1.0.0", &bytes), &path).unwrap_err();
        assert!(
            err.to_string().starts_with(crate::error::ERR_EMPTY_BUNDLE),
            "{err}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_recorded_path_that_escapes_is_refused_at_uninstall_time() {
        let root = scratch("escape");
        let store = Store::new(&root);
        let bytes = tarball(&[("plugin.json", b"{}")]);
        let path = write_tarball(&root, &bytes);
        install(&store, &bundle_for("alpha", "1.0.0", &bytes), &path).expect("install");

        // Hand-edit the record the way a bad actor (or a bug) might.
        let mut set = store.load().expect("load");
        let record = set.bundles.first_mut().expect("one record");
        record.files.push(InstalledFile {
            path: "../outside.txt".to_string(),
            sha256: sha256_hex(b"x"),
        });
        let text = serde_json::to_vec_pretty(&set).expect("encode");
        fs::write(store.record_path(), text).expect("write");

        // Loading refuses it, so uninstall never even gets to delete.
        let err = store.load().unwrap_err();
        assert!(
            err.to_string()
                .starts_with(crate::error::ERR_RECORD_CORRUPT),
            "{err}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_transient_permission_denied_is_retried() {
        let mut attempts = 0;
        let moved = retry_permission_denied(|| {
            attempts += 1;
            if attempts < 3 {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "a scanner still holds a file",
                ))
            } else {
                Ok("moved")
            }
        })
        .expect("the third attempt");
        assert_eq!(moved, "moved");
        assert_eq!(attempts, 3);
    }

    #[test]
    fn a_replacement_swaps_the_files_and_the_record() {
        let root = scratch("replace-ok");
        let store = Store::new(&root);
        let old = tarball(&[("a.txt", b"old a"), ("old.txt", b"removed")]);
        let old_path = write_tarball(&root, &old);
        install(&store, &bundle_for("alpha", "1.0.0", &old), &old_path).expect("install old");

        let new = tarball(&[("a.txt", b"new a"), ("new.txt", b"added")]);
        let new_path = write_tarball(&root, &new);
        let replaced = replace_with(
            &store,
            &bundle_for("alpha", "2.0.0", &new),
            &new_path,
            &SignaturePolicy::default(),
        )
        .expect("replace");

        assert_eq!(replaced.replaced_version.as_deref(), Some("1.0.0"));
        assert_eq!(replaced.installed.version, "2.0.0");
        assert_eq!(replaced.installed.files, vec!["a.txt", "new.txt"]);
        assert_eq!(
            fs::read(store.bundle_dir("alpha").join("a.txt")).expect("read"),
            b"new a".to_vec()
        );
        assert!(store.bundle_dir("alpha").join("new.txt").is_file());
        assert!(!store.bundle_dir("alpha").join("old.txt").exists());
        let records = list(&store).expect("list");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].version, "2.0.0");
        assert_eq!(records[0].paths(), vec!["a.txt", "new.txt"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn replacing_an_absent_bundle_installs_it_fresh() {
        let root = scratch("replace-fresh");
        let store = Store::new(&root);
        let bytes = tarball(&[("a.txt", b"a")]);
        let path = write_tarball(&root, &bytes);
        let replaced = replace_with(
            &store,
            &bundle_for("alpha", "1.0.0", &bytes),
            &path,
            &SignaturePolicy::default(),
        )
        .expect("fresh");
        assert_eq!(replaced.replaced_version, None);
        assert_eq!(replaced.installed.version, "1.0.0");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_replacement_restores_the_previous_bundle_and_record() {
        let root = scratch("replace-rollback");
        let store = Store::new(&root);
        let old = tarball(&[("a.txt", b"old a")]);
        let old_path = write_tarball(&root, &old);
        install(&store, &bundle_for("alpha", "1.0.0", &old), &old_path).expect("install old");

        let new = tarball(&[("a.txt", b"new a")]);
        let new_path = write_tarball(&root, &new);
        // A directory at the record's temporary path makes the final record
        // rename fail after the new directory has already moved into place.
        let blocker = root.join(format!("{}.tmp", crate::store::RECORD_NAME));
        fs::create_dir_all(&blocker).expect("blocker");

        let before = snapshot(&root);
        let err = replace_with(
            &store,
            &bundle_for("alpha", "2.0.0", &new),
            &new_path,
            &SignaturePolicy::default(),
        )
        .expect_err("record save must fail");
        assert!(!err.to_string().is_empty(), "{err}");
        assert_eq!(
            snapshot(&root),
            before,
            "a failed replacement changed the root"
        );
        assert_eq!(
            fs::read(store.bundle_dir("alpha").join("a.txt")).expect("read"),
            b"old a".to_vec()
        );
        let records = list(&store).expect("list");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].version, "1.0.0");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_edited_installed_bundle_blocks_replacement() {
        let root = scratch("replace-edited");
        let store = Store::new(&root);
        let old = tarball(&[("a.txt", b"old a")]);
        let old_path = write_tarball(&root, &old);
        install(&store, &bundle_for("alpha", "1.0.0", &old), &old_path).expect("install old");
        fs::write(store.bundle_dir("alpha").join("a.txt"), b"edited by user").expect("edit");

        let new = tarball(&[("a.txt", b"new a")]);
        let new_path = write_tarball(&root, &new);
        let before = snapshot(&root);
        let err = replace_with(
            &store,
            &bundle_for("alpha", "2.0.0", &new),
            &new_path,
            &SignaturePolicy::default(),
        )
        .expect_err("edited bundle must be kept");
        assert!(
            err.to_string().starts_with(crate::error::ERR_FILE_MODIFIED),
            "{err}"
        );
        assert_eq!(snapshot(&root), before);
        assert_eq!(
            fs::read(store.bundle_dir("alpha").join("a.txt")).expect("read"),
            b"edited by user".to_vec()
        );
        assert_eq!(list(&store).expect("list")[0].version, "1.0.0");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_permanent_error_is_not_retried() {
        let mut attempts = 0;
        let err = retry_permission_denied::<()>(|| {
            attempts += 1;
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "the staging tree is gone",
            ))
        })
        .expect_err("not found is not transient");
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(attempts, 1);
    }

    // --- previous-version snapshot and rollback ---------------------------

    fn replace_alpha(store: &Store, root: &Path, version: &str, body: &[u8]) -> PathBuf {
        let bytes = tarball(&[("a.txt", body)]);
        let path = root.join(format!("alpha-{version}.tar"));
        fs::write(&path, &bytes).expect("write tarball");
        replace_with(
            store,
            &bundle_for("alpha", version, &bytes),
            &path,
            &SignaturePolicy::default(),
        )
        .expect("replace");
        path
    }

    #[test]
    fn a_replacement_keeps_the_previous_version_and_rollback_restores_it() {
        let root = scratch("rollback-ok");
        let store = Store::new(&root);
        let old = tarball(&[("a.txt", b"old a")]);
        let old_path = write_tarball(&root, &old);
        install(&store, &bundle_for("alpha", "1.0.0", &old), &old_path).expect("install old");
        assert!(
            previous_of(&store, "alpha").expect("read").is_none(),
            "a fresh install has nothing to roll back to"
        );
        replace_alpha(&store, &root, "2.0.0", b"new a");

        let kept = previous_of(&store, "alpha")
            .expect("read")
            .expect("a snapshot is kept");
        assert_eq!(kept.record.version, "1.0.0");
        assert_eq!(kept.replaced_by, "2.0.0");
        assert!(store
            .previous_dir("alpha")
            .join("snapshots/0001/bundle")
            .is_dir());

        let rolled = rollback(&store, "alpha").expect("rollback");
        assert_eq!(rolled.version, "1.0.0");
        assert_eq!(rolled.displaced_version, "2.0.0");
        assert_eq!(rolled.files, vec!["a.txt"]);
        assert_eq!(
            fs::read(store.bundle_dir("alpha").join("a.txt")).expect("read"),
            b"old a".to_vec()
        );
        let records = list(&store).expect("list");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].version, "1.0.0");
        assert_eq!(records[0].sha256, bundle_for("alpha", "1.0.0", &old).sha256);
        assert!(
            !store.previous_dir("alpha").exists(),
            "rollback consumes the one-step snapshot"
        );
        // Second rollback has nothing left to restore.
        let err = rollback(&store, "alpha").unwrap_err();
        assert!(err.to_string().starts_with(ERR_NO_PREVIOUS), "{err}");
        assert_eq!(err.kind(), h_agent_core::ErrorKind::NotFound);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rollback_without_a_snapshot_is_not_found_and_changes_nothing() {
        let root = scratch("rollback-none");
        let store = Store::new(&root);
        let bytes = tarball(&[("a.txt", b"only")]);
        let path = write_tarball(&root, &bytes);
        install(&store, &bundle_for("alpha", "1.0.0", &bytes), &path).expect("install");
        let before = snapshot(&root);
        let err = rollback(&store, "alpha").unwrap_err();
        assert!(err.to_string().starts_with(ERR_NO_PREVIOUS), "{err}");
        assert_eq!(snapshot(&root), before);

        let missing = rollback(&store, "absent").unwrap_err();
        assert!(
            missing.to_string().starts_with(ERR_NOT_INSTALLED),
            "{missing}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rollback_refuses_an_edited_current_bundle_and_keeps_both_versions() {
        let root = scratch("rollback-edited-current");
        let store = Store::new(&root);
        let old = tarball(&[("a.txt", b"old a")]);
        let old_path = write_tarball(&root, &old);
        install(&store, &bundle_for("alpha", "1.0.0", &old), &old_path).expect("install old");
        replace_alpha(&store, &root, "2.0.0", b"new a");
        fs::write(store.bundle_dir("alpha").join("a.txt"), b"user edit").expect("edit");

        let err = rollback(&store, "alpha").unwrap_err();
        assert!(err.to_string().starts_with(ERR_FILE_MODIFIED), "{err}");
        assert_eq!(
            fs::read(store.bundle_dir("alpha").join("a.txt")).expect("read"),
            b"user edit".to_vec()
        );
        assert_eq!(list(&store).expect("list")[0].version, "2.0.0");
        assert!(
            previous_of(&store, "alpha").expect("read").is_some(),
            "the snapshot survives a refused rollback"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rollback_refuses_a_tampered_snapshot_before_moving_anything() {
        let root = scratch("rollback-tampered");
        let store = Store::new(&root);
        let old = tarball(&[("a.txt", b"old a")]);
        let old_path = write_tarball(&root, &old);
        install(&store, &bundle_for("alpha", "1.0.0", &old), &old_path).expect("install old");
        replace_alpha(&store, &root, "2.0.0", b"new a");
        fs::write(
            store
                .previous_dir("alpha")
                .join("snapshots/0001/bundle")
                .join("a.txt"),
            b"snapshot edited",
        )
        .expect("edit snapshot");

        let err = rollback(&store, "alpha").unwrap_err();
        assert!(err.to_string().starts_with(ERR_FILE_MODIFIED), "{err}");
        assert_eq!(
            fs::read(store.bundle_dir("alpha").join("a.txt")).expect("read"),
            b"new a".to_vec()
        );
        assert_eq!(list(&store).expect("list")[0].version, "2.0.0");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_install_records_its_origin_and_an_uninstall_drops_the_snapshot() {
        let root = scratch("record-origin");
        let store = Store::new(&root);
        let bytes = tarball(&[("a.txt", b"a")]);
        let path = write_tarball(&root, &bytes);
        let mut bundle = bundle_for("alpha", "1.0.0", &bytes);
        bundle.description = "an origin test".to_string();
        bundle.author = Some("acme".to_string());
        bundle.homepage = Some("https://example.invalid/alpha".to_string());
        install(&store, &bundle, &path).expect("install");
        record_source(&store, "alpha", "https://example.invalid/index.json").expect("source");
        let record = store.get("alpha").expect("read").expect("present");
        assert_eq!(record.description.as_deref(), Some("an origin test"));
        assert_eq!(record.author.as_deref(), Some("acme"));
        assert_eq!(
            record.homepage.as_deref(),
            Some("https://example.invalid/alpha")
        );
        assert_eq!(record.kind.as_deref(), Some("plugin"));
        assert_eq!(
            record.source.as_deref(),
            Some("https://example.invalid/index.json")
        );

        replace_alpha(&store, &root, "2.0.0", b"new a");
        assert!(previous_of(&store, "alpha").expect("read").is_some());
        uninstall(&store, "alpha").expect("uninstall");
        assert!(
            !store.previous_dir("alpha").exists(),
            "uninstall drops the previous-version snapshot too"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn consecutive_replacements_keep_a_history_that_can_be_rolled_back_step_by_step() {
        let root = scratch("rollback-history");
        let store = Store::new(&root);
        let v1 = tarball(&[("a.txt", b"one")]);
        let v1_path = write_tarball(&root, &v1);
        install(&store, &bundle_for("alpha", "1.0.0", &v1), &v1_path).expect("install v1");
        replace_alpha(&store, &root, "2.0.0", b"two");
        replace_alpha(&store, &root, "3.0.0", b"three");

        let history = history_of(&store, "alpha").expect("history");
        assert_eq!(history.len(), 2, "both displaced versions are kept");
        assert_eq!(history[0].snapshot.record.version, "2.0.0");
        assert_eq!(history[0].id, "0002");
        assert_eq!(history[1].snapshot.record.version, "1.0.0");
        assert_eq!(history[1].id, "0001");

        // Roll back to the older snapshot directly: the newer snapshot goes
        // away with the displaced install.
        let rolled = rollback_to(&store, "alpha", Some("0001")).expect("rollback to v1");
        assert_eq!(rolled.version, "1.0.0");
        assert_eq!(rolled.displaced_version, "3.0.0");
        assert_eq!(
            fs::read(store.bundle_dir("alpha").join("a.txt")).expect("read"),
            b"one".to_vec()
        );
        assert!(
            history_of(&store, "alpha").expect("history").is_empty(),
            "newer snapshot was consumed"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn history_is_bounded_and_rejects_an_unknown_snapshot_id() {
        let root = scratch("rollback-cap");
        let store = Store::new(&root);
        let v1 = tarball(&[("a.txt", b"v1")]);
        let v1_path = write_tarball(&root, &v1);
        install(&store, &bundle_for("alpha", "1.0.0", &v1), &v1_path).expect("install v1");
        for version in 2..=8 {
            replace_alpha(
                &store,
                &root,
                &format!("{version}.0.0"),
                format!("v{version}").as_bytes(),
            );
        }
        let history = history_of(&store, "alpha").expect("history");
        assert_eq!(history.len(), MAX_PREVIOUS_SNAPSHOTS);
        assert_eq!(history[0].snapshot.record.version, "7.0.0");
        assert_eq!(
            history.last().expect("oldest").snapshot.record.version,
            "3.0.0",
            "the oldest snapshots are pruned"
        );

        let err = rollback_to(&store, "alpha", Some("9999")).unwrap_err();
        assert!(err.to_string().starts_with(ERR_NO_PREVIOUS), "{err}");
        assert_eq!(list(&store).expect("list")[0].version, "8.0.0");

        let rolled = rollback_to(&store, "alpha", None).expect("newest rollback");
        assert_eq!(rolled.version, "7.0.0");
        assert_eq!(history_of(&store, "alpha").expect("history").len(), 4);
        let _ = fs::remove_dir_all(&root);
    }
}
