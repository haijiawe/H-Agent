//! `store.fsync` has to reach the store as a policy, not just parse.
//!
//! The unit that resolves it is one function in the CLI, and every other entry
//! point (`chat`, `web`, `verify`, `subagent`, `team`, `doctor`, and anything
//! that resolves a data directory) calls it. These tests pin the mapping: a
//! config file spelling `every` must produce a store that flushes per record,
//! and a file that says nothing must produce the grouped default.

use haijiawe_config::{Config, FSYNC_EVERY, FSYNC_TURN};

#[test]
fn the_configuration_names_the_policy_the_store_uses() {
    let mut cfg = Config::default();
    assert_eq!(cfg.store.fsync, FSYNC_TURN);
    let shipped = haijiawe_cli::store_policy(&cfg);
    assert_eq!(shipped.sync_every, haijiawe_session::DEFAULT_SYNC_EVERY);
    assert!(!shipped.no_fsync);

    cfg.store.fsync = FSYNC_EVERY.to_string();
    let every = haijiawe_cli::store_policy(&cfg);
    assert_eq!(every.sync_every, 1, "every means one flush per record");
    assert!(!every.no_fsync, "every is durable, not unflushed");

    cfg.store.fsync = FSYNC_TURN.to_string();
    assert!(
        haijiawe_cli::store_policy(&cfg).sync_every > 1,
        "turn groups flushes"
    );
}
