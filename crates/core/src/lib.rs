//! The frozen vocabulary every other crate shares.
//!
//! Seven things live here, and nothing else may: the [`contract::event`] envelope,
//! the [`contract::ids`] that name things, [`encoding::json`]'s canonical
//! encoding, [`primitives::digest`]'s SHA-256, [`encoding::codec`]'s base64
//! shapes, [`primitives::text`]'s UTF-8 truncation/clock, and the [`identity`]
//! constants that anchor the low-level name across crates. They are here
//! because a second definition of any of them is a second truth, and the whole
//! design of this harness rests on there being exactly one.
//!
//! Rules this crate keeps, and that its tests hold it to:
//!
//! * An event is validated at the boundary and never again. Validation checks
//!   the envelope only; payload members are described, not enforced, so a
//!   reader built today can read a log written a year from now.
//! * An unknown `type` is data, not an error. An unknown `v` is an error, not
//!   data. The difference is whether ignoring it can silently change meaning.
//! * Re-encoding a parsed event reproduces its bytes. Golden files are a
//!   contract here, not a convenience.

#![forbid(unsafe_code)]

pub mod contract;
pub mod encoding;
pub mod identity;
pub mod primitives;

// Flat aliases keep the old `haijiawe_core::<module>` paths working;
// the directories are the map, not a breaking change to the public surface.
pub use contract::{event, ids};
pub use encoding::{codec, json};
pub use primitives::{digest, error, text};

pub use contract::event::{Event, EventClass, EventType};
pub use contract::ids::{new_id, SessionId};
pub use encoding::json::canonical;
pub use primitives::digest::{fingerprint, sha256_bytes, sha256_hex, Sha256};
pub use primitives::error::{Error, ErrorKind, Result};
pub use primitives::text::{now_millis, truncate_utf8};
