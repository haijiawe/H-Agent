//! Shared, dependency-free helpers for Markdown-plus-frontmatter loaders.
//!
//! `h-agent-skill`, `h-agent-experts` and `h-agent-workbench` all read files
//! from a user-owned directory and turn what they read into deterministic
//! diagnostics. The *policies* differ — skills warn and drop, rosters and packs
//! refuse — so those parsers stay in their own crates. What they share is the
//! plumbing underneath: forward-slash paths, byte-stable I/O wording, a capped
//! reader behind a testable filesystem seam, the refusal envelope, and the
//! quote-aware helpers for the YAML subset.
//!
//! This crate is L0: it knows no agent vocabulary and has no dependencies.

#![forbid(unsafe_code)]

pub mod frontmatter;
pub mod fsio;
pub mod refusal;
pub mod text;
