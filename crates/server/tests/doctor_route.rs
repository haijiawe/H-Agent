//! `GET /api/doctor`: the CLI-owned report reaches the browser unchanged, and a
//! server embedded without a CLI says 501 instead of inventing checks.

mod common;

use common::Fixture;
use haijiawe_server::doctor_route::Admin;
use serde_json::{json, Value};
use std::sync::Arc;

struct FakeDoctor;

impl Admin for FakeDoctor {
    fn report(&self) -> Result<Value, String> {
        Ok(json!({
            "version": "0.4.0",
            "os": "windows",
            "arch": "x86_64",
            "rustVersion": "rustc 1.85.0",
            "configPath": "C:\\Users\\test\\.haijiawe\\config.json",
            "workspace": "C:\\work",
            "durationMs": 55,
            "checks": [
                {
                    "name": "model",
                    "status": "ok",
                    "detail": "HTTP 200 from the configured base URL"
                },
                {
                    "name": "mcp",
                    "status": "skip",
                    "detail": "not configured",
                    "hint": "install one to see it here"
                }
            ]
        }))
    }
}

#[test]
fn returns_the_cli_report_verbatim() {
    let fixture = Fixture::with("doctor", "report", "doctor-test", |options| {
        options.doctor_admin =
            Some(Arc::new(FakeDoctor) as haijiawe_server::doctor_route::AdminHandle);
    });
    let (status, body) = fixture.call("GET", "/api/doctor", None);
    assert_eq!(status, 200, "{body}");
    let report: Value = serde_json::from_str(&body).expect("JSON report");
    assert_eq!(report["version"], "0.4.0");
    assert_eq!(report["checks"][0]["name"], "model");
    assert_eq!(report["checks"][0]["status"], "ok");
    // A SKIP is a real verdict on the wire, not an omitted row: the panel must
    // be able to say "this check did not run" rather than showing eleven greens.
    assert_eq!(report["checks"][1]["status"], "skip");
    assert_eq!(report["checks"][1]["hint"], "install one to see it here");
}

#[test]
fn without_a_cli_the_route_says_501() {
    let fixture = Fixture::start("doctor", "absent", "doctor-test");
    let (status, body) = fixture.call("GET", "/api/doctor", None);
    assert_eq!(status, 501, "{body}");
    assert!(body.contains("not available"), "{body}");
}

#[test]
fn only_get_is_allowed() {
    let fixture = Fixture::with("doctor", "method", "doctor-test", |options| {
        options.doctor_admin =
            Some(Arc::new(FakeDoctor) as haijiawe_server::doctor_route::AdminHandle);
    });
    let (status, body) = fixture.call("POST", "/api/doctor", Some(&json!({})));
    assert_eq!(status, 405, "{body}");
}
