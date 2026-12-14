//! Publisher signatures: what a signed index buys, and what an unsigned one cannot.
//!
//! Every test here signs with a real Ed25519 key generated in the test, because
//! the failure this file is about is a *verification* failure: a fake signature
//! would only prove that the code path runs.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use agent_evolution_market::{
    install, install_with, sha256_hex, signed_message, Bundle, Signature, SignaturePolicy, Store,
    TrustedKey, TrustedKeys, ERR_SIGNATURE_INVALID, ERR_SIGNATURE_MISSING,
    ERR_SIGNATURE_UNKNOWN_KEY, ERR_TRUSTED_KEYS,
};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};

const TARBALL_GZ: &[u8] = include_bytes!("fixtures/fixture.tar.gz");
const TARBALL_GZ_SHA256: &str = "fc52df773ef9be8b2ad0bacf6a4908324117cbc64001f91637a2eb4224957683";

fn scratch(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "agent-evolution-market-sig-{}-{}-{label}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch");
    dir
}

/// A keypair generated for one test, with its key id.
struct Key {
    id: String,
    pair: Ed25519KeyPair,
}

impl Key {
    fn generate(id: &str) -> Key {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("generate a key");
        Key {
            id: id.to_string(),
            pair: Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("load the key"),
        }
    }

    fn trusted(&self) -> TrustedKey {
        TrustedKey {
            id: self.id.clone(),
            ed25519: agent_evolution_core::codec::base64_encode_padded(
                self.pair.public_key().as_ref(),
            ),
        }
    }

    fn signature_over(&self, name: &str, version: &str, sha256: &str) -> Signature {
        let message = signed_message(name, version, sha256);
        Signature {
            key_id: self.id.clone(),
            value: agent_evolution_market::encode_signature(
                self.pair.sign(message.as_bytes()).as_ref(),
            ),
        }
    }

    fn keyring(&self) -> TrustedKeys {
        TrustedKeys {
            version: 1,
            keys: vec![self.trusted()],
        }
    }
}

fn bundle(name: &str, version: &str) -> Bundle {
    Bundle {
        name: name.to_string(),
        version: version.to_string(),
        description: "a signed fixture".to_string(),
        author: Some("nobody".to_string()),
        keywords: None,
        homepage: None,
        tarball: format!("https://example.invalid/{name}-{version}.tar.gz"),
        sha256: TARBALL_GZ_SHA256.to_string(),
        size: TARBALL_GZ.len() as u64,
        engines: None,
        os: None,
        arch: None,
        signature: None,
    }
}

/// Write the fixture tarball into `dir` and return its path.
fn tarball(dir: &Path) -> PathBuf {
    let path = dir.join("fixture.tar.gz");
    fs::write(&path, TARBALL_GZ).expect("write tarball");
    assert_eq!(sha256_hex(TARBALL_GZ), TARBALL_GZ_SHA256);
    path
}

#[test]
fn a_signed_bundle_installs_and_the_record_names_the_key() {
    let dir = scratch("signed");
    let store = Store::new(&dir);
    let key = Key::generate("acme-2026");
    let mut published = bundle("signed-plugin", "1.0.0");
    published.signature =
        Some(key.signature_over(&published.name, &published.version, &published.sha256));
    let path = tarball(&dir);
    let keys = key.keyring();

    let installed = install_with(
        &store,
        &published,
        &path,
        &SignaturePolicy {
            keys: Some(&keys),
            require: false,
        },
    )
    .expect("a correctly signed bundle installs");
    assert_eq!(installed.signed_by.as_deref(), Some("acme-2026"));

    // The record is the durable half: "verified as the publisher's" has to survive
    // the install, or `market list` cannot answer it without the index.
    let record = store
        .get("signed-plugin")
        .expect("read the record")
        .expect("the record exists");
    assert_eq!(record.signed_by.as_deref(), Some("acme-2026"));
    let text = fs::read_to_string(store.record_path()).expect("installed.json");
    assert!(text.contains("\"signedBy\""), "{text}");
}

#[test]
fn a_signature_over_a_different_version_is_refused() {
    let dir = scratch("tampered");
    let store = Store::new(&dir);
    let key = Key::generate("acme-2026");
    let mut published = bundle("signed-plugin", "1.0.0");
    // Signed as 1.0.0, published as 1.0.1: the digest still matches the tarball,
    // and that is exactly the attack a digest alone cannot stop.
    published.signature = Some(key.signature_over("signed-plugin", "1.0.0", &published.sha256));
    published.version = "1.0.1".to_string();
    let path = tarball(&dir);
    let keys = key.keyring();

    let error = install_with(
        &store,
        &published,
        &path,
        &SignaturePolicy {
            keys: Some(&keys),
            require: false,
        },
    )
    .expect_err("a signature over other bytes is refused");
    assert_eq!(error.kind(), agent_evolution_core::ErrorKind::Refused);
    assert!(
        error.message().contains(ERR_SIGNATURE_INVALID),
        "{}",
        error.message()
    );
    // Nothing was unpacked: a refusal happens before the tarball is read.
    assert!(!store.bundle_dir("signed-plugin").exists());
    assert!(store.list().expect("list").is_empty());
}

#[test]
fn a_key_the_root_does_not_trust_is_named_and_refused() {
    let dir = scratch("unknown-key");
    let store = Store::new(&dir);
    let publisher = Key::generate("someone-else");
    let operator = Key::generate("acme-2026");
    let mut published = bundle("signed-plugin", "1.0.0");
    published.signature =
        Some(publisher.signature_over(&published.name, &published.version, &published.sha256));
    let path = tarball(&dir);
    let keys = operator.keyring();

    let error = install_with(
        &store,
        &published,
        &path,
        &SignaturePolicy {
            keys: Some(&keys),
            require: false,
        },
    )
    .expect_err("an untrusted key is refused");
    assert!(
        error.message().contains(ERR_SIGNATURE_UNKNOWN_KEY)
            && error.message().contains("someone-else"),
        "{}",
        error.message()
    );
}

#[test]
fn a_signed_bundle_without_a_keyring_is_refused_rather_than_trusted() {
    let dir = scratch("no-keyring");
    let store = Store::new(&dir);
    let key = Key::generate("acme-2026");
    let mut published = bundle("signed-plugin", "1.0.0");
    published.signature =
        Some(key.signature_over(&published.name, &published.version, &published.sha256));
    let path = tarball(&dir);

    let error = install(&store, &published, &path).expect_err("signed with nobody to check it");
    assert!(
        error.message().contains(ERR_TRUSTED_KEYS),
        "{}",
        error.message()
    );
}

#[test]
fn require_signature_refuses_an_unsigned_index() {
    let dir = scratch("required");
    let store = Store::new(&dir);
    let key = Key::generate("acme-2026");
    let published = bundle("plain-plugin", "1.0.0");
    let path = tarball(&dir);
    let keys = key.keyring();

    let error = install_with(
        &store,
        &published,
        &path,
        &SignaturePolicy {
            keys: Some(&keys),
            require: true,
        },
    )
    .expect_err("nothing unsigned enters a root that demands signatures");
    assert!(
        error.message().contains(ERR_SIGNATURE_MISSING),
        "{}",
        error.message()
    );
}

#[test]
fn an_unsigned_index_still_installs_under_the_default_policy() {
    let dir = scratch("unsigned");
    let store = Store::new(&dir);
    let published = bundle("plain-plugin", "1.0.0");
    let path = tarball(&dir);

    let installed = install(&store, &published, &path).expect("unsigned, allowed");
    assert_eq!(installed.signed_by, None);
    assert_eq!(
        store
            .get("plain-plugin")
            .expect("read")
            .expect("record")
            .signed_by,
        None
    );
}

#[test]
fn a_keyring_of_another_generation_or_shape_is_refused_whole() {
    let missing = TrustedKeys::parse(br#"{"keys":[]}"#).expect_err("no version");
    assert!(
        missing.message().contains(ERR_TRUSTED_KEYS) && missing.message().contains("missing"),
        "{}",
        missing.message()
    );
    let future = TrustedKeys::parse(br#"{"version":2,"keys":[]}"#).expect_err("a later generation");
    assert!(
        future.message().contains("version 2"),
        "{}",
        future.message()
    );
    let short = TrustedKeys::parse(br#"{"version":1,"keys":[{"id":"k","ed25519":"aGk="}]}"#)
        .expect_err("a key that is not 32 bytes");
    assert!(short.message().contains("32"), "{}", short.message());
    let twice = TrustedKeys::parse(
        br#"{"version":1,"keys":[
            {"id":"k","ed25519":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="},
            {"id":"k","ed25519":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="}
        ]}"#,
    )
    .expect_err("one id twice");
    assert!(twice.message().contains("twice"), "{}", twice.message());
}

#[test]
fn the_keyring_on_disk_is_what_install_reads() {
    let dir = scratch("from-disk");
    let store = Store::new(&dir);
    let key = Key::generate("acme-2026");
    let mut published = bundle("signed-plugin", "1.0.0");
    published.signature =
        Some(key.signature_over(&published.name, &published.version, &published.sha256));
    fs::write(
        store.root().join("trusted-keys.json"),
        agent_evolution_market::encode_keys(&key.keyring()),
    )
    .expect("write the keyring");
    let loaded = TrustedKeys::load(&store)
        .expect("load")
        .expect("a keyring exists");
    let path = tarball(&dir);

    let installed = install_with(
        &store,
        &published,
        &path,
        &SignaturePolicy {
            keys: Some(&loaded),
            require: true,
        },
    )
    .expect("installs with the keyring it read from disk");
    assert_eq!(installed.signed_by.as_deref(), Some("acme-2026"));
}
