//! Publisher signatures: the half of "verified" that a digest cannot give.
//!
//! A digest answers "are these the bytes the index described". It cannot answer
//! "did the publisher describe them", because whoever can replace the index can
//! replace the digest with it. A signature is what closes that: the index carries
//! a hybrid Ed25519 + ML-DSA-65 signature by a key the operator already trusts,
//! and both halves are checked against the same three facts install already
//! depends on — name, version and tarball digest — so a signed digest cannot be
//! replayed under another name. Requiring ML-DSA-65 alongside Ed25519 keeps the
//! classically proven half while adding a post-quantum half (FIPS 204).
//!
//! # What is signed
//!
//! Exactly this text, UTF-8, `\n`-separated, no trailing newline:
//!
//! ```text
//! agent bundle v2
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
//! {"version":2,"keys":[{"id":"acme-2026","ed25519":"<base64, 32 bytes>","mlDsa65":"<base64, 1952 bytes>","expiresAt":"2027-01-01","revoked":false}]}
//! ```
//!
//! `expiresAt` (`YYYY-MM-DD`, UTC) and `revoked` are optional; an expired or
//! revoked key never verifies, and a keyring with a malformed date is refused.
//!
//! One key pairs a 32-byte Ed25519 public key with a 1952-byte ML-DSA-65 public
//! key, both base64 (standard, padded). Ids are unique and plain — they appear in
//! messages and in the install record.
//!
//! # Fail closed
//!
//! * A bundle that *is* signed is refused when the key is unknown, either half of
//!   the signature is missing or malformed, or either check fails. It is not
//!   installed with a warning.
//! * A bundle that is signed and no keyring exists is refused too: "signed by
//!   somebody I have never heard of" is not better than unsigned.
//! * A bundle that is *not* signed installs only when the caller did not demand a
//!   signature. [`SignaturePolicy::require`] is that demand, and it is the CLI's
//!   `--require-signature`.
//! * A keyring this build does not understand (another version, an unknown field,
//!   a key that is not the exact key size) is refused as a whole rather than read
//!   for the parts it happens to understand.
//! * Version 1 keyrings and signatures used Ed25519 alone; they are refused
//!   because a post-quantum half is required. Regenerate the keyring and sign
//!   with version 2.

use h_agent_core::codec::{base64_decode, base64_encode_padded};
use ml_dsa::{
    EncodedSignature, EncodedVerifyingKey, Generate, Keypair as MlDsaKeypair, MlDsa65,
    Signature as MlDsaSignature, Signer, SigningKey as MlDsaSigningKey, Verifier,
};
use ring::signature::KeyPair as _;
use serde::{Deserialize, Serialize};

use crate::error::{
    invalid_with, not_found_with, refuse_with, unsupported_with, ERR_SIGNATURE_INVALID,
    ERR_SIGNATURE_KEY_INACTIVE, ERR_SIGNATURE_MISSING, ERR_SIGNATURE_SHAPE,
    ERR_SIGNATURE_UNKNOWN_KEY, ERR_SIGNING_KEY, ERR_TRUSTED_KEYS,
};
use crate::index::{is_safe_name, Bundle};
use crate::store::Store;

/// The only trusted-key generation this build reads.
pub const TRUSTED_KEYS_VERSION: u32 = 2;
/// The keyring's file name, relative to the market root.
pub const TRUSTED_KEYS_NAME: &str = "trusted-keys.json";
/// The prefix of the message that is signed. Bumping it is how a future format
/// stops being verifiable by this build instead of silently cross-verifying.
pub const SIGNED_PREFIX: &str = "agent bundle v2";

const ED25519_PUBLIC_KEY_BYTES: usize = 32;
const ED25519_SIGNATURE_BYTES: usize = 64;
const ML_DSA_65_PUBLIC_KEY_BYTES: usize = 1952;
const ML_DSA_65_SIGNATURE_BYTES: usize = 3309;

/// One signature as the index carries it: both halves of the hybrid signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Signature {
    /// Which trusted key signed this.
    pub key_id: String,
    /// Standard base64 of the 64 Ed25519 signature bytes.
    pub ed25519: String,
    /// Standard base64 of the 3309 ML-DSA-65 signature bytes.
    pub ml_dsa65: String,
}

/// One key the operator trusts: both halves of the hybrid key pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TrustedKey {
    pub id: String,
    /// Standard base64 of the 32-byte Ed25519 public key.
    #[serde(default)]
    pub ed25519: String,
    /// Standard base64 of the 1952-byte ML-DSA-65 public key.
    #[serde(default)]
    pub ml_dsa65: String,
    /// Optional `YYYY-MM-DD` UTC expiry date; the key is inactive on and after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// Operator mark for a withdrawn key; kept in the keyring so old bundles fail closed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub revoked: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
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
    pub fn load(store: &Store) -> h_agent_core::Result<Option<TrustedKeys>> {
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
    pub fn parse(bytes: &[u8]) -> h_agent_core::Result<TrustedKeys> {
        let keys: TrustedKeys = serde_json::from_slice(bytes).map_err(|error| {
            invalid_with(
                ERR_TRUSTED_KEYS,
                format!(
                    "not a trusted-keys document: {error}; the shape is \
                     {{\"version\":2,\"keys\":[{{\"id\":\"...\",\"ed25519\":\"<base64>\",\"mlDsa65\":\"<base64>\"}}]}}"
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
            validate_public_key(
                position,
                &key.id,
                "ed25519",
                &key.ed25519,
                ED25519_PUBLIC_KEY_BYTES,
                "an Ed25519 public key is 32",
            )?;
            validate_public_key(
                position,
                &key.id,
                "mlDsa65",
                &key.ml_dsa65,
                ML_DSA_65_PUBLIC_KEY_BYTES,
                "an ML-DSA-65 public key is 1952",
            )?;
            if let Some(expires_at) = &key.expires_at {
                parse_utc_day(expires_at).map_err(|reason| {
                    invalid_with(
                        ERR_TRUSTED_KEYS,
                        format!(
                            "keys[{position}] ({:?}).expiresAt {expires_at:?} {reason}",
                            key.id
                        ),
                    )
                })?;
            }
        }
        Ok(keys)
    }

    /// The key with this id, if the operator trusts it.
    pub fn key(&self, id: &str) -> Option<&TrustedKey> {
        self.keys.iter().find(|key| key.id == id)
    }
}

fn validate_public_key(
    position: usize,
    id: &str,
    field: &str,
    encoded: &str,
    expected: usize,
    description: &str,
) -> h_agent_core::Result<()> {
    match base64_decode(encoded) {
        Some(bytes) if bytes.len() == expected => Ok(()),
        Some(bytes) => Err(invalid_with(
            ERR_TRUSTED_KEYS,
            format!(
                "keys[{position}] ({id:?}).{field} is {} bytes; {description}",
                bytes.len()
            ),
        )),
        None => Err(invalid_with(
            ERR_TRUSTED_KEYS,
            format!(
                "keys[{position}] ({id:?}).{field} is not standard base64; {description} bytes encoded with padding"
            ),
        )),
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
pub fn verify(bundle: &Bundle, keys: &TrustedKeys) -> h_agent_core::Result<String> {
    verify_at(bundle, keys, current_utc_day())
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let shifted_month = if month > 2 {
        month as i64 - 3
    } else {
        month as i64 + 9
    };
    let doy = (153 * shifted_month + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn parse_utc_day(raw: &str) -> Result<i64, &'static str> {
    let mut parts = raw.split('-');
    let (Some(y), Some(m), Some(d), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("must be YYYY-MM-DD");
    };
    if y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return Err("must be YYYY-MM-DD");
    }
    let year = y
        .parse::<i64>()
        .ok()
        .filter(|year| *year >= 1970)
        .ok_or("has an invalid year")?;
    let month = m
        .parse::<u32>()
        .ok()
        .filter(|month| (1..=12).contains(month))
        .ok_or("has an invalid month")?;
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    let day = d
        .parse::<u32>()
        .ok()
        .filter(|day| (1..=max_day).contains(day))
        .ok_or("has an invalid day")?;
    Ok(days_from_civil(year, month, day))
}

fn current_utc_day() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| (elapsed.as_secs() / 86_400) as i64)
        .unwrap_or(0)
}

/// Like [`verify`], with an explicit current UTC day for deterministic checks.
pub fn verify_at(
    bundle: &Bundle,
    keys: &TrustedKeys,
    now_day: i64,
) -> h_agent_core::Result<String> {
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
    if key.revoked {
        return Err(refuse_with(
            ERR_SIGNATURE_KEY_INACTIVE,
            format!(
                "{} {} is signed by {:?}, which is marked revoked in {}",
                bundle.name, bundle.version, key.id, TRUSTED_KEYS_NAME
            ),
        ));
    }
    if let Some(expires_at) = &key.expires_at {
        let expiry_day = parse_utc_day(expires_at).map_err(|reason| {
            invalid_with(
                ERR_TRUSTED_KEYS,
                format!("key {:?}.expiresAt {expires_at:?} {reason}", key.id),
            )
        })?;
        if now_day >= expiry_day {
            return Err(refuse_with(
                ERR_SIGNATURE_KEY_INACTIVE,
                format!(
                    "{} {} is signed by {:?}, whose expiry date {expires_at} has passed in UTC",
                    bundle.name, bundle.version, key.id
                ),
            ));
        }
    }
    let Some(public_key) = base64_decode(&key.ed25519) else {
        // `TrustedKeys::parse` already refused this, but a caller can build the
        // struct in code, and a key that is not base64 must not verify anything.
        return Err(invalid_with(
            ERR_TRUSTED_KEYS,
            format!("key {:?} is not standard base64", key.id),
        ));
    };
    if public_key.len() != ED25519_PUBLIC_KEY_BYTES {
        return Err(invalid_with(
            ERR_TRUSTED_KEYS,
            format!(
                "key {:?} has an Ed25519 public key of {} bytes; expected {ED25519_PUBLIC_KEY_BYTES}",
                key.id,
                public_key.len()
            ),
        ));
    }
    let Some(pq_public_key) = base64_decode(&key.ml_dsa65) else {
        return Err(invalid_with(
            ERR_TRUSTED_KEYS,
            format!(
                "key {:?} has an ML-DSA-65 public key that is not standard base64",
                key.id
            ),
        ));
    };
    if pq_public_key.len() != ML_DSA_65_PUBLIC_KEY_BYTES {
        return Err(invalid_with(
            ERR_TRUSTED_KEYS,
            format!(
                "key {:?} has an ML-DSA-65 public key of {} bytes; expected {ML_DSA_65_PUBLIC_KEY_BYTES}",
                key.id,
                pq_public_key.len()
            ),
        ));
    }
    let Some(ed25519_bytes) = base64_decode(&signature.ed25519) else {
        return Err(invalid_with(
            ERR_SIGNATURE_SHAPE,
            format!(
                "{} {}: Ed25519 signature half is not standard base64",
                bundle.name, bundle.version
            ),
        ));
    };
    if ed25519_bytes.len() != ED25519_SIGNATURE_BYTES {
        return Err(invalid_with(
            ERR_SIGNATURE_SHAPE,
            format!(
                "{} {}: Ed25519 signature half is {} bytes; expected {ED25519_SIGNATURE_BYTES}",
                bundle.name,
                bundle.version,
                ed25519_bytes.len()
            ),
        ));
    }
    let Some(pq_bytes) = base64_decode(&signature.ml_dsa65) else {
        return Err(invalid_with(
            ERR_SIGNATURE_SHAPE,
            format!(
                "{} {}: ML-DSA-65 signature half is not standard base64",
                bundle.name, bundle.version
            ),
        ));
    };
    if pq_bytes.len() != ML_DSA_65_SIGNATURE_BYTES {
        return Err(invalid_with(
            ERR_SIGNATURE_SHAPE,
            format!(
                "{} {}: ML-DSA-65 signature half is {} bytes; expected {ML_DSA_65_SIGNATURE_BYTES}",
                bundle.name,
                bundle.version,
                pq_bytes.len()
            ),
        ));
    }
    let message = signed_message(&bundle.name, &bundle.version, &bundle.sha256);
    let invalid = |half: &str| {
        refuse_with(
            ERR_SIGNATURE_INVALID,
            format!(
                "{} {}: the {half} half of the hybrid signature does not match {:?} over its name, version and sha256; \
                 the index and the tarball do not come from the same publisher",
                bundle.name, bundle.version, key.id
            ),
        )
    };
    if ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &public_key)
        .verify(message.as_bytes(), &ed25519_bytes)
        .is_err()
    {
        return Err(invalid("Ed25519"));
    }
    let encoded_key =
        EncodedVerifyingKey::<MlDsa65>::try_from(pq_public_key.as_slice()).map_err(|_| {
            invalid_with(
                ERR_TRUSTED_KEYS,
                format!("key {:?} has an invalid ML-DSA-65 public key", key.id),
            )
        })?;
    let verifying_key = ml_dsa::VerifyingKey::<MlDsa65>::decode(&encoded_key);
    let encoded_signature =
        EncodedSignature::<MlDsa65>::try_from(pq_bytes.as_slice()).map_err(|_| {
            invalid_with(
                ERR_SIGNATURE_SHAPE,
                format!(
                    "{} {}: invalid ML-DSA-65 signature encoding",
                    bundle.name, bundle.version
                ),
            )
        })?;
    let Some(pq_signature) = MlDsaSignature::<MlDsa65>::decode(&encoded_signature) else {
        return Err(invalid("ML-DSA-65"));
    };
    if verifying_key
        .verify(message.as_bytes(), &pq_signature)
        .is_err()
    {
        return Err(invalid("ML-DSA-65"));
    }
    Ok(key.id.clone())
}

/// Enforce a policy: verify what is there, and refuse when a signature is
/// demanded and absent.
///
/// Returns the signing key id, or `None` for "unsigned and allowed".
pub fn enforce(
    bundle: &Bundle,
    policy: &SignaturePolicy<'_>,
) -> h_agent_core::Result<Option<String>> {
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

/// Base64 of both halves of a hybrid signature, for the producing half and for
/// tests: returns `(ed25519, ml_dsa65)`.
pub fn encode_signature(ed25519: &[u8], ml_dsa65: &[u8]) -> (String, String) {
    (
        base64_encode_padded(ed25519),
        base64_encode_padded(ml_dsa65),
    )
}

/// A trusted-key document, serialised the way this build writes it.
pub fn encode_keys(keys: &TrustedKeys) -> String {
    // Pretty-printed because this file is edited by a human, and a one-line JSON
    // blob is a file people edit wrongly.
    serde_json::to_string_pretty(keys).unwrap_or_else(|_| "{}".to_string())
}

/// Version of the publisher signing-key document this build produces and reads.
pub const SIGNING_KEY_VERSION: u32 = 1;

/// A publisher's hybrid signing key: Ed25519 PKCS#8 plus the 32-byte ML-DSA-65
/// seed. This file is secret; keep it out of bundles and repositories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SigningKeyFile {
    pub version: u32,
    pub id: String,
    /// Standard base64 of the Ed25519 PKCS#8 document.
    pub ed25519: String,
    /// Standard base64 of the 32-byte ML-DSA-65 seed.
    pub ml_dsa_65: String,
}

impl SigningKeyFile {
    /// Generate a fresh key pair for `id`; returns the secret document and the
    /// public half to place in `trusted-keys.json`.
    pub fn generate(id: &str) -> h_agent_core::Result<(SigningKeyFile, TrustedKey)> {
        if !is_safe_name(id) {
            return Err(invalid_with(
                ERR_SIGNING_KEY,
                format!("signing key id {id:?} is not a plain key id"),
            ));
        }
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|_| invalid_with(ERR_SIGNING_KEY, "could not generate Ed25519 key pair"))?;
        let ed_pair = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
            .map_err(|_| invalid_with(ERR_SIGNING_KEY, "could not load generated Ed25519 key"))?;
        let ed25519_public = ed_pair.public_key().as_ref().to_vec();
        let pq_signing = MlDsaSigningKey::<MlDsa65>::generate();
        let pq_seed = pq_signing.to_seed();
        let pq_public = pq_signing.verifying_key().encode();
        let key = SigningKeyFile {
            version: SIGNING_KEY_VERSION,
            id: id.to_string(),
            ed25519: base64_encode_padded(pkcs8.as_ref()),
            ml_dsa_65: base64_encode_padded(pq_seed.as_slice()),
        };
        let public = TrustedKey {
            id: id.to_string(),
            ed25519: base64_encode_padded(&ed25519_public),
            ml_dsa65: base64_encode_padded(pq_public.as_slice()),
            expires_at: None,
            revoked: false,
        };
        Ok((key, public))
    }

    /// Parse and validate a signing-key document, deriving both public keys so a
    /// mismatched or corrupt secret half is refused when it is loaded.
    pub fn parse(bytes: &[u8]) -> h_agent_core::Result<SigningKeyFile> {
        let key: SigningKeyFile = serde_json::from_slice(bytes).map_err(|error| {
            invalid_with(
                ERR_SIGNING_KEY,
                format!("not a signing-key document: {error}"),
            )
        })?;
        if key.version != SIGNING_KEY_VERSION {
            return Err(unsupported_with(
                ERR_SIGNING_KEY,
                format!(
                    "signing-key document version {} is not {SIGNING_KEY_VERSION}",
                    key.version
                ),
            ));
        }
        if !is_safe_name(&key.id) {
            return Err(invalid_with(
                ERR_SIGNING_KEY,
                format!("signing key id {:?} is not a plain key id", key.id),
            ));
        }
        key.ed25519_keypair()?;
        key.pq_signing_key()?;
        Ok(key)
    }

    /// Public half of this key, ready to write into `trusted-keys.json`.
    pub fn trusted_key(&self) -> h_agent_core::Result<TrustedKey> {
        let ed_pair = self.ed25519_keypair()?;
        let pq = self.pq_signing_key()?;
        Ok(TrustedKey {
            id: self.id.clone(),
            ed25519: base64_encode_padded(ed_pair.public_key().as_ref()),
            ml_dsa65: base64_encode_padded(pq.verifying_key().encode().as_slice()),
            expires_at: None,
            revoked: false,
        })
    }

    /// Sign the canonical bundle message; both halves must verify under
    /// [`SigningKeyFile::trusted_key`].
    pub fn sign(&self, name: &str, version: &str, sha256: &str) -> h_agent_core::Result<Signature> {
        let message = signed_message(name, version, sha256);
        let ed_pair = self.ed25519_keypair()?;
        let ed_signature = ed_pair.sign(message.as_bytes()).as_ref().to_vec();
        let pq = self.pq_signing_key()?;
        let pq_signature = pq.sign(message.as_bytes()).encode();
        let (ed25519, ml_dsa65) = encode_signature(&ed_signature, pq_signature.as_slice());
        Ok(Signature {
            key_id: self.id.clone(),
            ed25519,
            ml_dsa65,
        })
    }

    fn ed25519_keypair(&self) -> h_agent_core::Result<ring::signature::Ed25519KeyPair> {
        let pkcs8 = base64_decode(&self.ed25519).ok_or_else(|| {
            invalid_with(
                ERR_SIGNING_KEY,
                "Ed25519 private key is not standard base64",
            )
        })?;
        ring::signature::Ed25519KeyPair::from_pkcs8(&pkcs8).map_err(|_| {
            invalid_with(
                ERR_SIGNING_KEY,
                "Ed25519 private key is not a valid PKCS#8 document",
            )
        })
    }

    fn pq_signing_key(&self) -> h_agent_core::Result<MlDsaSigningKey<MlDsa65>> {
        let seed_bytes = base64_decode(&self.ml_dsa_65).ok_or_else(|| {
            invalid_with(ERR_SIGNING_KEY, "ML-DSA-65 seed is not standard base64")
        })?;
        let seed = ml_dsa::Seed::try_from(seed_bytes.as_slice()).map_err(|_| {
            invalid_with(
                ERR_SIGNING_KEY,
                format!("ML-DSA-65 seed is {} bytes; expected 32", seed_bytes.len()),
            )
        })?;
        Ok(MlDsaSigningKey::<MlDsa65>::from_seed(&seed))
    }
}
