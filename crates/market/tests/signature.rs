//! Publisher signatures: what a signed index buys, and what an unsigned one cannot.
//!
//! Every test here signs with a real hybrid Ed25519 + ML-DSA-65 key generated in
//! the test, because the failure this file is about is a *verification* failure:
//! a fake signature would only prove that the code path runs.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use h_agent_market::{
    install, install_with, sha256_hex, signed_message, Bundle, Signature, SignaturePolicy, Store,
    TrustedKey, TrustedKeys, ERR_SIGNATURE_INVALID, ERR_SIGNATURE_MISSING,
    ERR_SIGNATURE_UNKNOWN_KEY, ERR_TRUSTED_KEYS,
};
use ml_dsa::{Generate, Keypair, MlDsa65, Signer, SigningKey};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};

const TARBALL_GZ: &[u8] = include_bytes!("fixtures/fixture.tar.gz");
const TARBALL_GZ_SHA256: &str = "fc52df773ef9be8b2ad0bacf6a4908324117cbc64001f91637a2eb4224957683";

fn scratch(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "agent-market-sig-{}-{}-{label}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch");
    dir
}

/// A hybrid key pair generated for one test, with its key id.
struct Key {
    id: String,
    pair: Ed25519KeyPair,
    pq: SigningKey<MlDsa65>,
}

impl Key {
    fn generate(id: &str) -> Key {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("generate a key");
        Key {
            id: id.to_string(),
            pair: Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("load the key"),
            pq: SigningKey::<MlDsa65>::generate(),
        }
    }

    fn trusted(&self) -> TrustedKey {
        let pq_public = self.pq.verifying_key().encode();
        TrustedKey {
            id: self.id.clone(),
            ed25519: h_agent_core::codec::base64_encode_padded(self.pair.public_key().as_ref()),
            ml_dsa65: h_agent_core::codec::base64_encode_padded(pq_public.as_ref()),
            expires_at: None,
            revoked: false,
        }
    }

    fn signature_over(&self, name: &str, version: &str, sha256: &str) -> Signature {
        let message = signed_message(name, version, sha256);
        let pq_signature = self.pq.sign(message.as_bytes());
        let (ed25519, ml_dsa65) = h_agent_market::encode_signature(
            self.pair.sign(message.as_bytes()).as_ref(),
            pq_signature.encode().as_ref(),
        );
        Signature {
            key_id: self.id.clone(),
            ed25519,
            ml_dsa65,
        }
    }

    fn keyring(&self) -> TrustedKeys {
        TrustedKeys {
            version: 2,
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
        kind: None,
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
    assert_eq!(error.kind(), h_agent_core::ErrorKind::Refused);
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
    let legacy = TrustedKeys::parse(
        br#"{"version":1,"keys":[{"id":"k","ed25519":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="}]}"#,
    )
    .expect_err("version 1 is Ed25519-only and no longer trusted");
    assert!(
        legacy.message().contains("version 1") && legacy.message().contains("2"),
        "{}",
        legacy.message()
    );
    let future = TrustedKeys::parse(br#"{"version":3,"keys":[]}"#).expect_err("a later generation");
    assert!(
        future.message().contains("version 3"),
        "{}",
        future.message()
    );
    let short_ed25519 = h_agent_core::codec::base64_encode_padded(&[0u8; 32]);
    let short_ml_dsa = h_agent_core::codec::base64_encode_padded(&[0u8; 1952]);
    let short = TrustedKeys::parse(
        format!(
            r#"{{"version":2,"keys":[{{"id":"k","ed25519":"aGk=","mlDsa65":"{short_ml_dsa}"}}]}}"#
        )
        .as_bytes(),
    )
    .expect_err("a key that is not 32 bytes");
    assert!(short.message().contains("32"), "{}", short.message());
    let short_pq = TrustedKeys::parse(
        format!(
            r#"{{"version":2,"keys":[{{"id":"k","ed25519":"{short_ed25519}","mlDsa65":"aGk="}}]}}"#
        )
        .as_bytes(),
    )
    .expect_err("a post-quantum key that is not 1952 bytes");
    assert!(
        short_pq.message().contains("1952"),
        "{}",
        short_pq.message()
    );
    let twice = TrustedKeys::parse(
        format!(
            r#"{{"version":2,"keys":[
                {{"id":"k","ed25519":"{short_ed25519}","mlDsa65":"{short_ml_dsa}"}},
                {{"id":"k","ed25519":"{short_ed25519}","mlDsa65":"{short_ml_dsa}"}}
            ]}}"#
        )
        .as_bytes(),
    )
    .expect_err("one id twice");
    assert!(twice.message().contains("twice"), "{}", twice.message());
}

#[test]
fn both_halves_of_the_hybrid_signature_must_verify() {
    let dir = scratch("hybrid-both-halves");
    let store = Store::new(&dir);
    let key = Key::generate("acme-2026");
    let keys = key.keyring();
    let path = tarball(&dir);

    let mut published = bundle("signed-plugin", "1.0.0");
    let pristine = key.signature_over(&published.name, &published.version, &published.sha256);

    let mut bad_ed25519 = pristine.clone();
    bad_ed25519.ed25519 = flip_base64(&bad_ed25519.ed25519);
    published.signature = Some(bad_ed25519);
    let error = install_with(
        &store,
        &published,
        &path,
        &SignaturePolicy {
            keys: Some(&keys),
            require: true,
        },
    )
    .expect_err("a wrong Ed25519 half is refused even with a valid ML-DSA-65 half");
    assert!(
        error.message().contains(ERR_SIGNATURE_INVALID),
        "{}",
        error.message()
    );

    let mut bad_ml_dsa = pristine.clone();
    bad_ml_dsa.ml_dsa65 = flip_base64(&bad_ml_dsa.ml_dsa65);
    published.signature = Some(bad_ml_dsa);
    let error = install_with(
        &store,
        &published,
        &path,
        &SignaturePolicy {
            keys: Some(&keys),
            require: true,
        },
    )
    .expect_err("a wrong ML-DSA-65 half is refused even with a valid Ed25519 half");
    assert!(
        error.message().contains(ERR_SIGNATURE_INVALID),
        "{}",
        error.message()
    );
    assert!(!store.bundle_dir("signed-plugin").exists());
}

fn flip_base64(text: &str) -> String {
    let mut bytes = text.as_bytes().to_vec();
    let index = bytes.len() / 2;
    bytes[index] = if bytes[index] == b'A' { b'B' } else { b'A' };
    String::from_utf8(bytes).expect("base64 is utf-8")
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
        h_agent_market::encode_keys(&key.keyring()),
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

#[test]
fn expired_and_revoked_keys_fail_closed() {
    let key = Key::generate("acme-2026");
    let mut published = bundle("signed-plugin", "1.0.0");
    published.signature =
        Some(key.signature_over(&published.name, &published.version, &published.sha256));
    let before = h_agent_market::verify_at(
        &published,
        &TrustedKeys {
            version: 2,
            keys: vec![TrustedKey {
                expires_at: Some("2026-12-30".to_string()),
                ..key.trusted()
            }],
        },
        20816,
    )
    .expect("day before expiry verifies");
    assert_eq!(before, "acme-2026");
    let error = h_agent_market::verify_at(
        &published,
        &TrustedKeys {
            version: 2,
            keys: vec![TrustedKey {
                expires_at: Some("2026-12-30".to_string()),
                ..key.trusted()
            }],
        },
        20817,
    )
    .expect_err("expiry day refuses the key");
    assert!(
        error
            .message()
            .contains(h_agent_market::ERR_SIGNATURE_KEY_INACTIVE),
        "{}",
        error.message()
    );

    let error = h_agent_market::verify_at(
        &published,
        &TrustedKeys {
            version: 2,
            keys: vec![TrustedKey {
                revoked: true,
                ..key.trusted()
            }],
        },
        20816,
    )
    .expect_err("revoked key refuses the bundle");
    assert!(
        error
            .message()
            .contains(h_agent_market::ERR_SIGNATURE_KEY_INACTIVE),
        "{}",
        error.message()
    );
}

#[test]
fn keyring_parses_optional_policy_and_rejects_bad_dates() {
    let key = TrustedKey {
        id: "acme-2026".to_string(),
        ed25519: h_agent_core::codec::base64_encode_padded(&[0u8; 32]),
        ml_dsa65: h_agent_core::codec::base64_encode_padded(&[0u8; 1952]),
        expires_at: Some("2026-12-30".to_string()),
        revoked: false,
    };
    let encoded = h_agent_market::encode_keys(&TrustedKeys {
        version: 2,
        keys: vec![key.clone()],
    });
    let parsed = TrustedKeys::parse(encoded.as_bytes()).expect("parse policy fields");
    assert_eq!(parsed.keys[0], key);
    let bad = encoded.replace("2026-12-30", "2026-02-30");
    let error = TrustedKeys::parse(bad.as_bytes()).expect_err("invalid date refused");
    assert!(
        error.message().contains(ERR_TRUSTED_KEYS),
        "{}",
        error.message()
    );
}
