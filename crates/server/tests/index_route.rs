//! `GET /api/index` and `POST /api/index/rebuild`: the CLI-owned index status
//! reaches the browser, a missing index is a normal state, and an embedded
//! server without a CLI says 501 rather than opening a database it does not own.

mod common;

use common::Fixture;
use haijiawe_server::index_route::{Admin, Report, Stats};
use serde_json::Value;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

struct FakeIndex {
    reads: AtomicUsize,
    rebuilds: AtomicUsize,
}

impl FakeIndex {
    fn new() -> Self {
        Self {
            reads: AtomicUsize::new(0),
            rebuilds: AtomicUsize::new(0),
        }
    }

    fn report(mode: &str) -> Report {
        Report {
            available: true,
            db: "C:\\Users\\test\\.haijiawe\\index.db".to_owned(),
            mode: Some(mode.to_owned()),
            stats: Some(Stats {
                sessions: 7,
                events: 91,
                bytes: 4096,
            }),
            message: None,
        }
    }
}

impl Admin for FakeIndex {
    fn stats(&self) -> Result<Report, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(Self::report("read-only"))
    }

    fn rebuild(&self) -> Result<Report, String> {
        self.rebuilds.fetch_add(1, Ordering::SeqCst);
        Ok(Self::report("rebuilt"))
    }
}

#[test]
fn reads_totals_from_the_cli_handle() {
    let fake = Arc::new(FakeIndex::new());
    let handle = Arc::clone(&fake) as Arc<dyn Admin>;
    let fixture = Fixture::with("index", "read", "index-test", move |options| {
        options.index_admin = Some(handle);
    });
    let (status, body) = fixture.call("GET", "/api/index", None);
    assert_eq!(status, 200, "{body}");
    let report: Value = serde_json::from_str(&body).expect("JSON report");
    assert_eq!(report["available"], true);
    assert_eq!(report["db"], "C:\\Users\\test\\.haijiawe\\index.db");
    assert_eq!(report["mode"], "read-only");
    assert_eq!(report["stats"]["sessions"], 7);
    assert_eq!(report["stats"]["events"], 91);
    assert_eq!(report["stats"]["bytes"], 4096);
    assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
    assert_eq!(fake.rebuilds.load(Ordering::SeqCst), 0);
}

#[test]
fn rebuild_is_a_post_and_reports_the_new_mode() {
    let fake = Arc::new(FakeIndex::new());
    let handle = Arc::clone(&fake) as Arc<dyn Admin>;
    let fixture = Fixture::with("index", "rebuild", "index-test", move |options| {
        options.index_admin = Some(handle);
    });
    let (status, body) = fixture.call("POST", "/api/index/rebuild", None);
    assert_eq!(status, 200, "{body}");
    let report: Value = serde_json::from_str(&body).expect("JSON report");
    assert_eq!(report["mode"], "rebuilt");
    assert_eq!(report["stats"]["sessions"], 7);
    assert_eq!(fake.rebuilds.load(Ordering::SeqCst), 1);
    assert_eq!(fake.reads.load(Ordering::SeqCst), 0);
}

#[test]
fn a_missing_index_is_reported_as_unavailable_not_zero_rows() {
    let fixture = Fixture::with("index", "missing", "index-test", |options| {
        struct Missing;
        impl Admin for Missing {
            fn stats(&self) -> Result<Report, String> {
                Ok(Report::missing("C:\\Users\\test\\.haijiawe\\index.db"))
            }
            fn rebuild(&self) -> Result<Report, String> {
                unreachable!("the panel only asks for a read first")
            }
        }
        options.index_admin = Some(Arc::new(Missing) as Arc<dyn Admin>);
    });
    let (status, body) = fixture.call("GET", "/api/index", None);
    assert_eq!(status, 200, "{body}");
    let report: Value = serde_json::from_str(&body).expect("JSON report");
    assert_eq!(report["available"], false);
    assert!(report.get("stats").is_none(), "{body}");
}

#[test]
fn without_a_cli_the_routes_say_501() {
    let fixture = Fixture::start("index", "absent", "index-test");
    let (status, body) = fixture.call("GET", "/api/index", None);
    assert_eq!(status, 501, "{body}");
    assert!(body.contains("not available"), "{body}");
    let (status, body) = fixture.call("POST", "/api/index/rebuild", None);
    assert_eq!(status, 501, "{body}");
}

#[test]
fn only_the_documented_methods_are_allowed() {
    let fixture = Fixture::with("index", "method", "index-test", |options| {
        options.index_admin = Some(Arc::new(FakeIndex::new()) as Arc<dyn Admin>);
    });
    let (status, body) = fixture.call("POST", "/api/index", None);
    assert_eq!(status, 405, "{body}");
    let (status, body) = fixture.call("GET", "/api/index/rebuild", None);
    assert_eq!(status, 405, "{body}");
}
