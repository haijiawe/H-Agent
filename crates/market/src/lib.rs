//! The plugin market: fetch an index, resolve a name, download a tarball, prove
//! its digest, unpack it, and remember what was installed.
//!
//! This crate is the *consumer* side of a market — the index is an HTTP document
//! and a bundle is a tarball. [`pack`] is the one producer step: it turns a local
//! directory into the very artifact the consumer verifies, using the same codec,
//! but nothing here hosts an index or signs anything. It is the only place in the
//! tree that decides whether bytes from the network are the bytes a publisher
//! signed for, so the interesting code is the verification, not the fetching.
//!
//! # The rules this crate refuses to bend
//!
//! * **A digest is checked against the bytes actually received**, after they are
//!   on disk, and a mismatch deletes the file and reports both digests. A
//!   tampered tarball is refused, not installed-with-a-warning.
//! * **Nothing is extracted before verification, and nothing is moved into place
//!   before extraction finishes.** An install is all-or-nothing; a failure leaves
//!   the root exactly as it was.
//! * **Every extracted path lands under the destination.** Refused at the reader
//!   (absolute, `..`, drive prefixes, non-file types) and again at the writer
//!   (symbolic links in the destination, canonical containment). Two checks that
//!   are not the same check.
//! * **Uninstall deletes only what the record lists, and only if it is unchanged.**
//!   A user's edit is data loss, so a changed file stops the whole uninstall.
//! * **An unknown version is refused, never guessed.** Index generation 1 and
//!   record generation 1 are the only ones this build reads; a different one is
//!   an error with its number in it.
//!
//! # Dependency budget
//!
//! `flate2` and `tar` are not in it, so [`mod@inflate`] is a hand-written RFC 1951
//! decoder (stored, fixed-Huffman and dynamic-Huffman blocks) and [`tar`] is a
//! hand-written reader. `ring` supplies SHA-256, which is already in the budget
//! for TLS. The tests are what keep that honest: the vectors in [`mod@inflate`] are
//! pinned from a reference implementation, and one real `tar -czf` blob produced
//! on this machine is embedded with its digest pinned.
//!
//! # Layout of a market root
//!
//! ```text
//! <root>/installed.json     the record: name, version, digest, files+digests
//! <root>/bundles/<name>/    one directory per installed bundle
//! <root>/.staging/          where an install is assembled before it moves
//! <root>/.previous/<name>/  the version the last replacement displaced
//! ```

#![forbid(unsafe_code)]

#[path = "shared/error.rs"]
pub mod error;

#[path = "archive/crc32.rs"]
pub mod crc32;
#[path = "archive/gzip.rs"]
pub mod gzip;
#[path = "archive/hash.rs"]
pub mod hash;
#[path = "archive/inflate.rs"]
pub mod inflate;
#[path = "archive/tar.rs"]
pub mod tar;
#[path = "archive/unpack.rs"]
pub mod unpack;

#[path = "install/download.rs"]
pub mod download;
#[path = "install/index.rs"]
pub mod index;
#[path = "install/install.rs"]
pub mod install;
#[path = "install/pack.rs"]
pub mod pack;
#[path = "install/signature.rs"]
pub mod signature;
#[path = "install/store.rs"]
pub mod store;

pub use download::{download, verify_file};
pub use error::*;
pub use gzip::{gunzip, is_gzip};
pub use hash::{is_sha256_hex, sha256_hex};
pub use index::{
    host_platform, Bundle, Engines, Index, Platform, INDEX_VERSION, KNOWN_ARCH, KNOWN_KINDS,
    KNOWN_OS,
};
pub use inflate::inflate;
pub use install::{
    extract_to, history_of, install, install_bytes, install_with, list, modified_files,
    previous_of, record_source, replace_with, rollback, rollback_to, uninstall, Installed,
    PreviousInstall, Removed, Replaced, RolledBack, SnapshotEntry, MAX_PREVIOUS_SNAPSHOTS,
};
pub use pack::{pack_dir, Packed};
pub use signature::{
    encode_keys, encode_signature, enforce, signed_message, verify, verify_at, Signature,
    SignaturePolicy, SigningKeyFile, TrustedKey, TrustedKeys, SIGNED_PREFIX, SIGNING_KEY_VERSION,
    TRUSTED_KEYS_NAME, TRUSTED_KEYS_VERSION,
};
pub use store::{
    InstalledFile, InstalledRecord, InstalledSet, Store, BUNDLES_DIR, PREVIOUS_DIR, RECORD_NAME,
    RECORD_VERSION,
};
pub use tar::{parse_tar, Archive, Entry, MAX_ENTRIES};
pub use unpack::{unpack, Unpacked};
