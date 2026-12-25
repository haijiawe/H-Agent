//! Argument shapes shared by the local and remote filesystem tools.

use serde::Deserialize;

#[derive(Deserialize)]
pub(crate) struct ReadArgs {
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) offset: i64,
    #[serde(default)]
    pub(crate) limit: i64,
}

#[derive(Deserialize)]
pub(crate) struct WriteArgs {
    pub(crate) path: String,
    pub(crate) content: String,
    #[serde(default, rename = "idempotencyKey")]
    pub(crate) idempotency_key: String,
}

#[derive(Deserialize)]
pub(crate) struct GlobArgs {
    pub(crate) pattern: String,
    #[serde(default)]
    pub(crate) path: String,
}

#[derive(Deserialize)]
pub(crate) struct GrepArgs {
    pub(crate) pattern: String,
    #[serde(default)]
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) include: String,
    #[serde(default)]
    pub(crate) max_results: i64,
}
