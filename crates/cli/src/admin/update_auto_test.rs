use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn temp_home(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "h-agent-update-auto-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("create temp home");
    path
}

#[test]
fn auto_state_roundtrips_through_the_state_file() {
    let home = temp_home("state");
    let mut state = AutoState {
        enabled: true,
        interval_hours: 12,
        install: true,
        platform: "windows".to_string(),
        task_name: TASK_NAME.to_string(),
        ..AutoState::default()
    };
    state.last_run_at = Some(1700000000);
    state.last_status = Some("update_available".to_string());
    state.last_current = Some("1.0.1".to_string());
    state.last_latest = Some("1.0.2".to_string());
    state.last_latest_tag = Some("v1.0.2".to_string());
    state.last_error = Some("none".to_string());
    save_state(&home, &state).expect("save state");
    let loaded = load_state(&home).expect("load state");
    assert_eq!(loaded, state);
    let missing = temp_home("missing");
    let default = load_state(&missing).expect("missing state uses defaults");
    assert!(!default.enabled);
    assert_eq!(default.interval_hours, DEFAULT_INTERVAL_HOURS);
    let _ = fs::remove_dir_all(home);
    let _ = fs::remove_dir_all(missing);
}

#[test]
fn windows_task_arguments_quote_the_exe_and_pick_a_valid_schedule() {
    let exe = Path::new(r"C:\Program Files\H-Agent\h-agent.exe");
    let daily = windows_create_args(exe, true, 24);
    let daily: Vec<String> = daily
        .into_iter()
        .map(|item| item.to_string_lossy().into_owned())
        .collect();
    assert!(daily.contains(&"/Create".to_string()));
    assert!(daily.contains(&"/TN".to_string()));
    assert!(daily.contains(&TASK_NAME.to_string()));
    assert!(daily.contains(&"/F".to_string()));
    assert_eq!(
        daily[4],
        r#""C:\Program Files\H-Agent\h-agent.exe" update auto run --install"#
    );
    let sc = daily.iter().position(|item| item == "/SC").expect("/SC");
    assert_eq!(daily[sc + 1], "DAILY");
    let hourly = windows_create_args(exe, false, 6);
    let hourly: Vec<String> = hourly
        .into_iter()
        .map(|item| item.to_string_lossy().into_owned())
        .collect();
    let sc = hourly.iter().position(|item| item == "/SC").expect("/SC");
    assert_eq!(hourly[sc + 1], "HOURLY");
    assert_eq!(hourly[sc + 2], "/MO");
    assert_eq!(hourly[sc + 3], "6");
    assert!(!hourly[4].contains("--install"));
    assert!(windows_query_args().iter().any(|item| item == "/Query"));
    assert!(windows_delete_args().iter().any(|item| item == "/Delete"));
}

#[test]
fn launchd_plist_has_interval_arguments_and_xml_escaping() {
    let plist = render_launchd_plist(Path::new("/opt/H & A/h-agent"), true, 24);
    assert!(plist.contains("<string>com.h-agent.autoupdate</string>"));
    assert!(plist.contains("<string>/opt/H &amp; A/h-agent</string>"));
    assert!(plist.contains("<string>--install</string>"));
    assert!(plist.contains("<integer>86400</integer>"));
    assert!(plist.contains("<key>StartInterval</key>"));
    assert!(!render_launchd_plist(Path::new("/opt/h-agent"), false, 1).contains("--install"));
    assert!(render_launchd_plist(Path::new("/opt/h-agent"), false, 1)
        .contains("<integer>3600</integer>"));
}

#[test]
fn systemd_units_carry_the_exec_and_timer_interval() {
    let service = render_systemd_service(Path::new("/opt/H A/h-agent"), true);
    assert!(service.contains("Type=oneshot"));
    assert!(service.contains("ExecStart=\"/opt/H A/h-agent\" update auto run --install"));
    let timer = render_systemd_timer(6);
    assert!(timer.contains("OnBootSec=5min"));
    assert!(timer.contains("OnUnitActiveSec=6h"));
    assert!(timer.contains("Persistent=true"));
    assert!(timer.contains("WantedBy=timers.target"));
    assert!(!render_systemd_service(Path::new("/opt/h-agent"), false).contains("--install"));
}

#[test]
fn auto_flag_parser_validates_interval_and_unknown_flags() {
    let mut stderr = Vec::new();
    let args: Vec<String> = ["--json", "--install", "--interval-hours", "12"]
        .iter()
        .map(|item| item.to_string())
        .collect();
    let parsed = parse_auto_args(&args, &mut stderr).expect("parse valid flags");
    assert!(parsed.json);
    assert!(parsed.install);
    assert_eq!(parsed.interval_hours, Some(12));
    for bad in ["0", "25", "abc"] {
        let mut stderr = Vec::new();
        let args = vec!["--interval-hours".to_string(), bad.to_string()];
        assert_eq!(parse_auto_args(&args, &mut stderr), Err(EXIT_USAGE));
        assert!(!stderr.is_empty());
    }
    let mut stderr = Vec::new();
    let args = vec!["--bogus".to_string()];
    assert_eq!(parse_auto_args(&args, &mut stderr), Err(EXIT_USAGE));
}
