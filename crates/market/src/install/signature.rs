//! Publisher signatures: the half of "verified" that a digest cannot give.
//!
//! A digest answers "are these the bytes the index described". It cannot answer
//! "did the publisher describe them", because whoever can replace the index can
//! replace the digest with it. A signature is what closes that: the index carries
//! an Ed25519 signature by a key the operator already trusts, and it is checked
//! against the same three facts install already depends on — name, version and
//! tarball digest — so a signed digest cannot be replayed under another name.
//!
//! # What is signed
//!
//! Exactly this text, UTF-8, `\n`-separated, no trailing newline:
//!
//! ```text
//! agent-evolution bundle v1
//! name: <name>
//! version: <version>
//! sha256: <64 lowercase hex>
//! ```
//!
//! One canonical string rather than "sign the JSON": JSON has several equally
//! valid spellings of the same document (key order, whitespace, escapes), and a
//! signature over a spelling is a signature over something a re-serialising
//! publisher can break by accident. This text has one form.
//!
//! # What is trusted
//!
//! `<market root>/trusted-keys.json`:
//!
//! ```json
//! {"version":1,"keys":[{"id":"acme-2026","ed25519":"<base64, 32 bytes>"}]}
//! ```
//!
//! One key is one 32-byte Ed25519 public key, base64 (standard, padded). Ids are
//! unique and plain — they appear in messages and in the install record.
//!
//! # Fail closed
//!
//! * A bundle that *is* signed is refused when the key is unknown, the bytes are
//!   not a signature, or the check fails. It is not installed with a warning.
//! * A bundle that is signed and no keyring exists is refused too: "signed by
//!   somebody I have never heard of" is not better than unsigned.
//! * A bundle that is *not* signed installs only when the caller did not demand a
//!   signature. [`SignaturePolicy::require`] is that demand, and it is the CLI's
//!   `--require-signature`.
//! * A keyring this build does not understand (another version, an unknown field,
//!   a key that is not 32 bytes) is refused as a whole rather than read for the
//!   parts it happens to understand.

use agent_evolution_core::codec::{base64_decode, base64_encode_padded};
use serde::{Deserialize, Serialize};

use crate::error::{
    invalid_with, not_found_with, refuse_with, unsupported_with, ERR_SIGNATURE_INVALID,
    ERR_SIGNATURE_MISSING, ERR_SIGNATURE_SHAPE, ERR_SIGNATURE_UNKNOWN_KEY, ERR_TRUSTED_KEYS,
};
use crate::index::{is_safe_name, Bundle};
use crate::store::Store;

/// The only trusted-key generation this build reads.
pub const TRUSTED_KEYS_VERSION: u32 = 1;
/// The keyring's file name, relative to the market root.
pub const TRUSTED_KEYS_NAME: &str = "trusted-keys.json";
/// The prefix of the message that is signed. Bumping it is how a future format
/// stops being verifiable by this build instead of silently cross-verifying.
pub const SIGNED_PREFIX: &str = "agent-evolution bundle v1";

/// One signature as the index carries it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Signature {
    /// Which trusted key signed this.
    pub key_id: String,
    /// Standard base64 of the 64 signature bytes.
    pub value: String,
}

/// One key the operator trusts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TrustedKey {
    pub id: String,
    /// Standard base64 of the 32-byte Ed25519 public key.
    pub ed25519: String,
}

/// The keyring document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TrustedKeys {
    /// Declared, not defaulted: `0` means the field was missing and is refused
    /// with that as the reason.
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub keys: Vec<TrustedKey>,
}

/// What an install demands of a bundle's signature.
///
/// The default is "verify what is there, do not insist on any": an unsigned index
/// keeps installing exactly as it did, and a signed one cannot be ignored by
/// accident. `require` is the operator saying "nothing unsigned enters this root".
#[derive(Debug, Clone, Copy, Default)]
pub struct SignaturePolicy<'a> {
    pub keys: Option<&'a TrustedKeys>,
    pub require: bool,
}

impl TrustedKeys {
    /// Read `<root>/trusted-keys.json`. `Ok(None)` when there is none: an operator
    /// who has not configured trust has not configured it, which is different from
    /// a keyring that is broken.
    pub fn load(store: &Store) -> agent_evolution_core::Result<Option<TrustedKeys>> {
        let path = store.root().join(TRUSTED_KEYS_NAME);
        match std::fs::read(&path) {
            Ok(bytes) => TrustedKeys::parse(&bytes).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(not_found_with(
                ERR_TRUSTED_KEYS,
                format!("cannot read {}: {error}", path.display()),
            )),
        }
    }

    /// Parse and check a keyring. Every refusal names the key or field.
    pub fn parse(bytes: &[u8]) -> agent_evolution_core::Result<TrustedKeys> {
        let keys: TrustedKeys = serde_json::from_slice(bytes).map_err(|error| {
            invalid_with(
                ERR_TRUSTED_KEYS,
                format!(
                    "not a trusted-keys document: {error}; the shape is \
                     {{\"version\":1,\"keys\":[{{\"id\":\"...\",\"ed25519\":\"<base64>\"}}]}}"
                ),
            )
        })?;
        if keys.version != TRUSTED_KEYS_VERSION {
            return Err(unsupported_with(
                ERR_TRUSTED_KEYS,
                if keys.version == 0 {
                    format!(
                        "\"version\" is missing; this build reads trusted-keys documents of version {TRUSTED_KEYS_VERSION}"
                    )
                } else {
                    format!(
                        "this document is version {} but this build reads {TRUSTED_KEYS_VERSION}",
                        keys.version
                    )
                },
            ));
        }
        let mut seen: Vec<&str> = Vec::with_capacity(keys.keys.len());
        for (position, key) in keys.keys.iter().enumerate() {
            if !is_safe_name(&key.id) {
                return Err(invalid_with(
                    ERR_TRUSTED_KEYS,
                    format!("keys[{position}].id {:?} is not a plain key id", key.id),
                ));
            }
            if seen.contains(&key.id.as_str()) {
                return Err(invalid_with(
                    ERR_TRUSTED_KEYS,
                    format!("keys[{position}].id {:?} appears twice", key.id),
                ));
            }
            seen.push(&key.id);
            match base64_decode(&key.ed25519) {
                Some(bytes) if bytes.len() == 32 => {}
                Some(bytes) => {
                    return Err(invalid_with(
                        ERR_TRUSTED_KEYS,
                        format!(
                            "keys[{position}] ({:?}) is {} bytes; an Ed25519 public key is 32",
                            key.id,
                            bytes.len()
                        ),
                    ));
                }
                None => {
                    return Err(invalid_with(
                        ERR_TRUSTED_KEYS,
                        format!(
                            "keys[{position}] ({:?}) is not standard base64; a key is 32 bytes encoded with padding",
                            key.id
                        ),
                    ));
                }
            }
        }
        Ok(keys)
    }

    /// The key with this id, if the operator trusts it.
    pub fn key(&self, id: &str) -> Option<&TrustedKey> {
        self.keys.iter().find(|key| key.id == id)
    }
}

/// The canonical text a publisher signs.
///
/// Public because the producing half of a market (a release script, a future
/// `market sign`) has to sign the same bytes this crate verifies, and a second
/// spelling of the format is the bug this function exists to prevent.
pub fn signed_message(name: &str, version: &str, sha256: &str) -> String {
    format!("{SIGNED_PREFIX}\nname: {name}\nversion: {version}\nsha256: {sha256}")
}

/// Check one bundle's signature against a keyring; returns the key id that
/// signed it.
///
/// The caller decides whether an unsigned bundle is acceptable — this function's
/// job is only "is the signature this bundle carries a true one". A bundle with
/// no signature is [`ERR_SIGNATURE_MISSING`], so a caller that wants to allow it
/// has to say so explicitly instead of treating "no signature" as success.
pub fn verify(bundle: &Bundle, keys: &TrustedKeys) -> agent_evolution_core::Result<String> {
    let Some(signature) = &bundle.signature else {
        return Err(refuse_with(
            ERR_SIGNATURE_MISSING,
            format!("{} {} carries no signature", bundle.name, bundle.version),
        ));
    };
    let Some(key) = keys.key(&signature.key_id) else {
        return Err(refuse_with(
            ERR_SIGNATURE_UNKNOWN_KEY,
            format!(
                "{} {} is signed by {:?}, which is not in {}; add the key or do not install it",
                bundle.name, bundle.version, signature.key_id, TRUSTED_KEYS_NAME
            ),
        ));
    };
    let Some(public_key) = base64_decode(&key.ed25519) else {
        // `TrustedKeys::parse` already refused this, but a caller can build the
        // struct in code, and a key that is not base64 must not verify anything.
        return Err(invalid_with(
            ERR_TRUSTED_KEYS,
            format!("key {:?} is not standard base64", key.id),
        ));
    };
    let Some(bytes) = base64_decode(&signature.value) else {
        return Err(invalid_with(
            ERR_SIGNATURE_SHAPE,
            format!(
                "{} {}: signature is not standard base64",
                bundle.name, bundle.version
            ),
        ));
    };
    if bytes.len() != 64 {
        return Err(invalid_with(
            ERR_SIGNATURE_SHAPE,
            format!(
                "{} {}: signature is {} bytes; an Ed25519 signature is 64",
                bundle.name,
                bundle.version,
                bytes.len()
            ),
        ));
    }
    let message = signed_message(&bundle.name, &bundle.version, &bundle.sha256);
    let verdict = ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &public_key)
        .verify(message.as_bytes(), &bytes);
    match verdict {
        Ok(()) => Ok(key.id.clone()),
        Err(_) => Err(refuse_with(
            ERR_SIGNATURE_INVALID,
            format!(
                "{} {}: the signature does not match {:?} over its name, version and sha256; \
                 the index and the tarball do not come from the same publisher",
                bundle.name, bundle.version, key.id
            ),
        )),
    }
}

/// Enforce a policy: verify what is there, and refuse when a signature is
/// demanded and absent.
///
/// Returns the signing key id, or `None` for "unsigned and allowed".
pub fn enforce(
    bundle: &Bundle,
    policy: &SignaturePolicy<'_>,
) -> agent_evolution_core::Result<Option<String>> {
    match (&bundle.signature, policy.keys) {
        (Some(_), Some(keys)) => verify(bundle, keys).map(Some),
        (Some(_), None) => Err(refuse_with(
            ERR_TRUSTED_KEYS,
            format!(
                "{} {} is signed, but no {} exists under the market root; \
                 a signed bundle is not installed unverified",
                bundle.name, bundle.version, TRUSTED_KEYS_NAME
            ),
        )),
        (None, _) if policy.require => Err(refuse_with(
            ERR_SIGNATURE_MISSING,
            format!(
                "{} {} carries no signature and --require-signature was given",
                bundle.name, bundle.version
            ),
        )),
        (None, _) => Ok(None),
    }
}

/// Base64 of a signature, for the producing half and for tests.
pub fn encode_signature(bytes: &[u8]) -> String {
    base64_encode_padded(bytes)
}

/// A trusted-key document, serialised the way this build writes it.
pub fn encode_keys(keys: &TrustedKeys) -> String {
    // Pretty-printed because this file is edited by a human, and a one-line JSON
    // blob is a file people edit wrongly.
    serde_json::to_string_pretty(keys).unwrap_or_else(|_| "{}".to_string())
}
