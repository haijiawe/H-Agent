//! Two turns can plan the same compaction range before either writes. The
//! server must make the overlap check and the append one critical section, or
//! both summaries land and the log claims the same history twice.

use haijiawe_core::{Event, EventType};
use haijiawe_server::api::Options;
use haijiawe_server::Server;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn concurrent_summaries_for_one_range_land_once() {
    let dir = std::env::temp_dir().join(format!(
        "haijiawe-compaction-race-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    let _temp = TempGuard(dir.clone());
    fs::create_dir_all(&dir).expect("temp dir");

    let server = Arc::new(
        Server::new(Options {
            data_dir: dir,
            ..Options::default()
        })
        .expect("start server"),
    );
    let session = "s_compaction_race";
    for text in ["one", "two", "three"] {
        server
            .append_event(
                session,
                &Event::new(
                    session.to_string(),
                    EventType::USER_MESSAGE,
                    Some(json!({ "text": text })),
                ),
            )
            .expect("append event");
    }

    let barrier = Arc::new(Barrier::new(2));
    let mut workers = Vec::new();
    for summary in ["first summary", "second summary"] {
        let server = Arc::clone(&server);
        let barrier = Arc::clone(&barrier);
        workers.push(thread::spawn(move || {
            barrier.wait();
            server
                .append_compaction_summary(session, 1, 2, summary)
                .expect("append summary")
        }));
    }
    let landed: Vec<bool> = workers
        .into_iter()
        .map(|worker| worker.join().expect("compaction worker"))
        .collect();
    assert_eq!(
        landed.iter().filter(|landed| **landed).count(),
        1,
        "exactly one writer may append the summary: {landed:?}"
    );

    let log = fs::read_to_string(server.path(session)).expect("read log");
    assert_eq!(
        log.matches("\"compaction/summary\"").count(),
        1,
        "the log must contain one summary, not two:\n{log}"
    );
}
