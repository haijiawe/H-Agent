//! Publisher signing-key documents and the `market sign` producer path.

use h_agent_market::{
    verify, Bundle, SigningKeyFile, TrustedKeys, ERR_SIGNING_KEY, TRUSTED_KEYS_VERSION,
};

const SHA256: &str = "fc52df773ef9be8b2ad0bacf6a4908324117cbc64001f91637a2eb4224957683";

fn bundle(version: &str, signature: Option<h_agent_market::Signature>) -> Bundle {
    Bundle {
        name: "signed-fixture".to_string(),
        version: version.to_string(),
        description: "a signed fixture".to_string(),
        author: Some("publisher".to_string()),
        keywords: None,
        homepage: None,
        tarball: format!("https://example.invalid/signed-fixture-{version}.tar.gz"),
        sha256: SHA256.to_string(),
        size: 123,
        engines: None,
        os: None,
        arch: None,
        signature,
        kind: None,
    }
}

#[test]
fn generated_signing_key_signs_a_bundle_that_verifies_and_tamper_fails() {
    let (key, public) = SigningKeyFile::generate("acme").expect("generate key");
    let text = serde_json::to_string(&key).expect("serialize");
    let loaded = SigningKeyFile::parse(text.as_bytes()).expect("parse key");
    assert_eq!(loaded, key);
    assert_eq!(loaded.trusted_key().expect("public half"), public);
    let signature = loaded
        .sign("signed-fixture", "1.0.0", SHA256)
        .expect("sign");
    let keyring = TrustedKeys {
        version: TRUSTED_KEYS_VERSION,
        keys: vec![public],
    };
    let signed = bundle("1.0.0", Some(signature));
    assert_eq!(verify(&signed, &keyring).expect("verify"), "acme");
    let tampered = bundle("2.0.0", signed.signature.clone());
    assert!(verify(&tampered, &keyring).is_err());
}

#[test]
fn malformed_signing_key_documents_are_refused() {
    let (key, _) = SigningKeyFile::generate("acme").expect("generate key");
    let mut wrong_version = key.clone();
    wrong_version.version = 2;
    let text = serde_json::to_string(&wrong_version).expect("serialize");
    let err = SigningKeyFile::parse(text.as_bytes()).expect_err("wrong version");
    assert!(err.message().contains(ERR_SIGNING_KEY), "{}", err.message());

    let mut bad_seed = key.clone();
    bad_seed.ml_dsa_65 = "AA==".to_string();
    let text = serde_json::to_string(&bad_seed).expect("serialize");
    assert!(SigningKeyFile::parse(text.as_bytes()).is_err());

    let mut bad_id = key;
    bad_id.id = "../acme".to_string();
    let text = serde_json::to_string(&bad_id).expect("serialize");
    assert!(SigningKeyFile::parse(text.as_bytes()).is_err());
}
