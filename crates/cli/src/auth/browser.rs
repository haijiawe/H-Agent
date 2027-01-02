//! `h-agent auth browser`: interactive browser logins saved as cookie profiles
//! for `web_fetch` and `research`.
//!
//! The login opens a visible Chromium window with a persistent profile, waits
//! for the operator to press Enter, exports the cookies over CDP and stores
//! them under `<dataDir>/web-auth/<name>.json`. Cookie values never appear in
//! stdout, stderr or list output.

use std::io::Write;
use std::path::Path;

use h_agent_tool::builtin::web_auth::{
    begin_browser_login, browser_profile_dir, list_profiles, load_profile, remove_profile,
    save_profile, validate_profile_name, ProfileSummary, WebAuthProfile,
};

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;
const DEFAULT_PROFILE: &str = "default";
const DEFAULT_TIMEOUT_SECS: u64 = 180;
const MIN_TIMEOUT_SECS: u64 = 5;
const MAX_TIMEOUT_SECS: u64 = 300;

fn usage() -> &'static str {
    "usage: h-agent auth browser login <url> [--profile <name>] [--browser <chromium|firefox|safari>] [--timeout <sec>] [--json]\n\
     \x20      h-agent auth browser list [--json]\n\
     \x20      h-agent auth browser logout <name> [--json]\n\
     Open a visible Chromium, Firefox or Safari window, sign in by hand, press Enter\n\
     and save the cookies as a named profile for `web_fetch`/`research` `auth` args.\n\
     Safari uses the shared macOS cookie jar and is only available on macOS.\n\
     Profiles are stored under <dataDir>/web-auth/ and never print cookie values.\n"
}

/// Entry point used by `crates/cli/src/lib.rs`, resolving the configured data
/// directory the same way other store-backed commands do.
pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if matches!(
        args.first().map(String::as_str),
        Some("-h" | "--help" | "help")
    ) {
        let _ = stdout.write_all(usage().as_bytes());
        return EXIT_OK;
    }
    let data_dir = match crate::default_data_dir() {
        Ok(dir) => dir,
        Err(error) => {
            let _ = writeln!(stderr, "h-agent auth browser: {}", error.message());
            return EXIT_FAILURE;
        }
    };
    let mut confirm = || -> std::io::Result<()> {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        Ok(())
    };
    run_in_with_confirm(&data_dir, args, stdout, stderr, &mut confirm)
}

/// Testable entry point with an explicit data directory and confirm callback.
pub fn run_in_with_confirm(
    data_dir: &Path,
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    confirm: &mut dyn FnMut() -> std::io::Result<()>,
) -> i32 {
    let Some(command) = args.first().map(String::as_str) else {
        let _ = stderr.write_all(usage().as_bytes());
        return EXIT_USAGE;
    };
    match command {
        "login" => login(data_dir, &args[1..], stdout, stderr, confirm),
        "list" => list(data_dir, &args[1..], stdout, stderr),
        "logout" => logout(data_dir, &args[1..], stdout, stderr),
        "-h" | "--help" | "help" => {
            let _ = stdout.write_all(usage().as_bytes());
            EXIT_OK
        }
        other => {
            let _ = writeln!(stderr, "h-agent auth browser: unknown command {other:?}");
            let _ = stderr.write_all(usage().as_bytes());
            EXIT_USAGE
        }
    }
}

struct Parsed<T> {
    value: T,
    json: bool,
    help: bool,
}

fn parse_login(
    args: &[String],
) -> std::result::Result<Parsed<(String, String, u64, String)>, String> {
    let mut url: Option<String> = None;
    let mut profile = DEFAULT_PROFILE.to_string();
    let mut timeout = DEFAULT_TIMEOUT_SECS;
    let mut browser = "chromium".to_string();
    let mut json = false;
    let mut help = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--json" => json = true,
            "-h" | "--help" => help = true,
            "--browser" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--browser needs chromium, firefox or safari".to_string())?;
                if value != "chromium" && value != "firefox" && value != "safari" {
                    return Err(format!(
                        "--browser must be chromium, firefox or safari, got {value:?}"
                    ));
                }
                browser = value.clone();
            }
            "--profile" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--profile needs a name".to_string())?;
                validate_profile_name(value).map_err(|reason| format!("--profile: {reason}"))?;
                profile = value.clone();
            }
            "--timeout" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--timeout needs seconds".to_string())?;
                let parsed: u64 = value.parse().map_err(|_| {
                    format!("--timeout needs an integer number of seconds, got {value:?}")
                })?;
                if !(MIN_TIMEOUT_SECS..=MAX_TIMEOUT_SECS).contains(&parsed) {
                    return Err(format!(
                        "--timeout must be between {MIN_TIMEOUT_SECS} and {MAX_TIMEOUT_SECS} seconds"
                    ));
                }
                timeout = parsed;
            }
            flag if flag.starts_with('-') => return Err(format!("unknown flag {flag:?}")),
            positional => {
                if url.is_some() {
                    return Err(format!("unexpected argument {positional:?}"));
                }
                url = Some(positional.to_string());
            }
        }
        index += 1;
    }
    if help {
        return Ok(Parsed {
            value: (String::new(), profile, timeout, browser),
            json,
            help: true,
        });
    }
    let url = url.ok_or_else(|| "login needs a URL".to_string())?;
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("URL must start with http:// or https://".into());
    }
    h_agent_net::Url::parse(&url).map_err(|error| format!("invalid URL: {}", error.message()))?;
    validate_profile_name(&profile).map_err(|reason| format!("--profile: {reason}"))?;
    Ok(Parsed {
        value: (url, profile, timeout, browser),
        json,
        help: false,
    })
}

fn login(
    data_dir: &Path,
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    confirm: &mut dyn FnMut() -> std::io::Result<()>,
) -> i32 {
    let parsed = match parse_login(args) {
        Ok(parsed) => parsed,
        Err(reason) => {
            let _ = writeln!(stderr, "h-agent auth browser login: {reason}");
            return EXIT_USAGE;
        }
    };
    if parsed.help {
        let _ = stdout.write_all(usage().as_bytes());
        return EXIT_OK;
    }
    let (url, name, timeout_secs, engine) = parsed.value;
    let browser_dir = match browser_profile_dir(data_dir, &name) {
        Ok(dir) => dir,
        Err(reason) => {
            let _ = writeln!(stderr, "h-agent auth browser login: {reason}");
            return EXIT_USAGE;
        }
    };
    let login = match begin_browser_login(&url, &browser_dir, timeout_secs * 1000, &engine) {
        Ok(login) => login,
        Err(reason) => {
            let _ = writeln!(stderr, "h-agent auth browser login: {reason}");
            return EXIT_FAILURE;
        }
    };
    let _ = writeln!(
        stderr,
        "opened {} for {url}\nlog in by hand in that window, then return here and press Enter to save profile {name:?} (Ctrl+C cancels)...",
        login.browser()
    );
    if let Err(error) = confirm() {
        let _ = writeln!(
            stderr,
            "h-agent auth browser login: reading confirmation: {error}"
        );
        return EXIT_FAILURE;
    }
    let result = match login.finish() {
        Ok(result) => result,
        Err(reason) => {
            let _ = writeln!(stderr, "h-agent auth browser login: {reason}");
            return EXIT_FAILURE;
        }
    };
    let saved_at = h_agent_core::now_millis();
    let profile = WebAuthProfile {
        version: 1,
        name: name.clone(),
        saved_at,
        source_url: url.clone(),
        cookies: result.cookies.clone(),
    };
    let path = match save_profile(data_dir, &profile) {
        Ok(path) => path,
        Err(reason) => {
            let _ = writeln!(stderr, "h-agent auth browser login: {reason}");
            return EXIT_FAILURE;
        }
    };
    if parsed.json {
        let summary = serde_json::json!({
            "name": name,
            "sourceUrl": url,
            "savedAt": saved_at,
            "cookieCount": result.cookies.len(),
            "skippedCookies": result.skipped,
            "url": result.url,
            "title": result.title,
        });
        if writeln!(stdout, "{summary}").is_err() {
            return EXIT_FAILURE;
        }
    } else {
        let _ = writeln!(
            stdout,
            "saved browser login profile {name:?}: {} cookies ({} skipped)",
            result.cookies.len(),
            result.skipped
        );
        let _ = writeln!(stdout, "  source: {url}");
        if !result.title.is_empty() {
            let _ = writeln!(stdout, "  page: {} ({})", result.title, result.url);
        } else {
            let _ = writeln!(stdout, "  page: {}", result.url);
        }
        let _ = writeln!(stdout, "  file: {}", path.display());
        let _ = writeln!(
            stdout,
            "use it with web_fetch/research: {{\"auth\":\"{name}\"}}"
        );
    }
    EXIT_OK
}

fn list(data_dir: &Path, args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "-h" | "--help" => {
                let _ = stdout.write_all(usage().as_bytes());
                return EXIT_OK;
            }
            other => {
                let _ = writeln!(
                    stderr,
                    "h-agent auth browser list: unexpected argument {other:?}"
                );
                return EXIT_USAGE;
            }
        }
    }
    let (summaries, invalid) = match list_profiles(data_dir) {
        Ok(result) => result,
        Err(reason) => {
            let _ = writeln!(stderr, "h-agent auth browser list: {reason}");
            return EXIT_FAILURE;
        }
    };
    for problem in &invalid {
        let _ = writeln!(stderr, "warning: skipped invalid profile {problem}");
    }
    if json {
        match serde_json::to_string(&summaries) {
            Ok(text) => {
                if writeln!(stdout, "{text}").is_err() {
                    return EXIT_FAILURE;
                }
            }
            Err(error) => {
                let _ = writeln!(stderr, "h-agent auth browser list: {error}");
                return EXIT_FAILURE;
            }
        }
        return EXIT_OK;
    }
    if summaries.is_empty() {
        let _ = writeln!(stdout, "no browser login profiles saved");
        return EXIT_OK;
    }
    let _ = writeln!(stdout, "NAME\tCOOKIES\tSAVED (UTC)\tSOURCE");
    for summary in &summaries {
        let saved = format_saved_at(summary);
        let _ = writeln!(
            stdout,
            "{}\t{}\t{}\t{}",
            summary.name, summary.cookie_count, saved, summary.source_url
        );
    }
    EXIT_OK
}

fn format_saved_at(summary: &ProfileSummary) -> String {
    let secs = summary.saved_at.div_euclid(1000);
    let (year, month, day, hour, minute, second) = crate::civil_from_epoch(secs);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

fn logout(data_dir: &Path, args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let mut name: Option<String> = None;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "-h" | "--help" => {
                let _ = stdout.write_all(usage().as_bytes());
                return EXIT_OK;
            }
            flag if flag.starts_with('-') => {
                let _ = writeln!(stderr, "h-agent auth browser logout: unknown flag {flag:?}");
                return EXIT_USAGE;
            }
            positional => {
                if name.is_some() {
                    let _ = writeln!(
                        stderr,
                        "h-agent auth browser logout: unexpected argument {positional:?}"
                    );
                    return EXIT_USAGE;
                }
                name = Some(positional.to_string());
            }
        }
    }
    let Some(name) = name else {
        let _ = writeln!(stderr, "h-agent auth browser logout: needs a profile name");
        return EXIT_USAGE;
    };
    if let Err(reason) = validate_profile_name(&name) {
        let _ = writeln!(stderr, "h-agent auth browser logout: {reason}");
        return EXIT_USAGE;
    }
    let (cookie_removed, browser_removed) = match remove_profile(data_dir, &name) {
        Ok(result) => result,
        Err(reason) => {
            let _ = writeln!(stderr, "h-agent auth browser logout: {reason}");
            return EXIT_FAILURE;
        }
    };
    if !cookie_removed && !browser_removed {
        let _ = writeln!(
            stderr,
            "h-agent auth browser logout: no saved profile {name:?}"
        );
        return EXIT_FAILURE;
    }
    if json {
        let summary = serde_json::json!({
            "name": name,
            "cookieFileRemoved": cookie_removed,
            "browserProfileRemoved": browser_removed,
        });
        if writeln!(stdout, "{summary}").is_err() {
            return EXIT_FAILURE;
        }
    } else {
        let _ = writeln!(
            stdout,
            "removed browser login profile {name:?} (cookies: {}, browser data: {})",
            if cookie_removed { "yes" } else { "no" },
            if browser_removed { "yes" } else { "no" }
        );
    }
    EXIT_OK
}

/// Resolve the profile path without loading it; used by diagnostics/tests.
pub fn profile_exists(data_dir: &Path, name: &str) -> bool {
    load_profile(data_dir, name).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-cli-browser-{tag}-{}-{}",
            std::process::id(),
            h_agent_core::now_millis()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run_cli(dir: &Path, args: &[&str]) -> (i32, String, String) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut confirm = || Ok(());
        let code = run_in_with_confirm(dir, &args, &mut out, &mut err, &mut confirm);
        (
            code,
            String::from_utf8_lossy(&out).into_owned(),
            String::from_utf8_lossy(&err).into_owned(),
        )
    }

    #[test]
    fn list_json_and_human_outputs_never_include_cookie_values() {
        let dir = temp_dir("list");
        let profile = WebAuthProfile {
            version: 1,
            name: "work".into(),
            saved_at: 1_767_225_600_000,
            source_url: "https://app.example.com/login".into(),
            cookies: vec![h_agent_tool::builtin::web_auth::BrowserCookie {
                name: "session".into(),
                value: "super-secret-value".into(),
                domain: ".example.com".into(),
                path: "/".into(),
                secure: true,
                http_only: true,
                expires: None,
                same_site: None,
            }],
        };
        save_profile(&dir, &profile).unwrap();

        let (code, out, err) = run_cli(&dir, &["list"]);
        assert_eq!(code, EXIT_OK, "{err}");
        assert!(out.contains("work"));
        assert!(out.contains("1"));
        assert!(out.contains("https://app.example.com/login"));
        assert!(!out.contains("super-secret-value"));
        assert!(!out.contains("session="));

        let (code, out, err) = run_cli(&dir, &["list", "--json"]);
        assert_eq!(code, EXIT_OK, "{err}");
        let parsed: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(parsed[0]["name"], "work");
        assert_eq!(parsed[0]["cookieCount"], 1);
        assert_eq!(parsed[0]["sourceUrl"], "https://app.example.com/login");
        assert!(!out.contains("super-secret-value"));

        // A corrupt profile is skipped with a warning instead of breaking list.
        std::fs::write(dir.join("web-auth").join("broken.json"), "{bad").unwrap();
        let (code, out, err) = run_cli(&dir, &["list", "--json"]);
        assert_eq!(code, EXIT_OK);
        assert!(err.contains("broken"));
        assert!(out.contains("work"));
        assert!(profile_exists(&dir, "work"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn logout_removes_cookie_file_and_browser_profile() {
        let dir = temp_dir("logout");
        let profile = WebAuthProfile {
            version: 1,
            name: "work".into(),
            saved_at: 1,
            source_url: "https://example.com/".into(),
            cookies: Vec::new(),
        };
        save_profile(&dir, &profile).unwrap();
        let browser_dir = browser_profile_dir(&dir, "work").unwrap();
        std::fs::create_dir_all(browser_dir.join("Default")).unwrap();
        std::fs::write(browser_dir.join("Default").join("Cookies"), b"x").unwrap();

        let (code, out, _) = run_cli(&dir, &["logout", "work", "--json"]);
        assert_eq!(code, EXIT_OK);
        let parsed: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(parsed["cookieFileRemoved"], true);
        assert_eq!(parsed["browserProfileRemoved"], true);
        assert!(!dir.join("web-auth").join("work.json").exists());
        assert!(!browser_dir.exists());

        let (code, _, err) = run_cli(&dir, &["logout", "work"]);
        assert_eq!(code, EXIT_FAILURE);
        assert!(err.contains("no saved profile"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn login_validates_arguments_before_opening_browser() {
        let dir = temp_dir("args");
        let (code, _, err) = run_cli(&dir, &["login"]);
        assert_eq!(code, EXIT_USAGE);
        assert!(err.contains("needs a URL"));
        let (code, _, err) = run_cli(&dir, &["login", "ftp://example.com"]);
        assert_eq!(code, EXIT_USAGE);
        assert!(err.contains("http:// or https://"));
        let (code, _, err) = run_cli(
            &dir,
            &["login", "https://example.com", "--profile", "../escape"],
        );
        assert_eq!(code, EXIT_USAGE);
        assert!(err.contains("--profile"));
        let (code, _, err) = run_cli(&dir, &["login", "https://example.com", "--timeout", "2"]);
        assert_eq!(code, EXIT_USAGE);
        assert!(err.contains("--timeout"));
        let (code, _, err) = run_cli(
            &dir,
            &["login", "https://example.com", "--browser", "opera"],
        );
        assert_eq!(code, EXIT_USAGE);
        assert!(err.contains("--browser"));
        let parsed = parse_login(&[
            "https://example.com".to_string(),
            "--browser".to_string(),
            "firefox".to_string(),
        ])
        .expect("parse firefox login");
        assert_eq!(parsed.value.3, "firefox");
        let parsed = parse_login(&[
            "https://example.com".to_string(),
            "--browser".to_string(),
            "safari".to_string(),
        ])
        .expect("parse safari login");
        assert_eq!(parsed.value.3, "safari");
        let default_parsed = parse_login(&["https://example.com".to_string()]).expect("parse");
        assert_eq!(default_parsed.value.3, "chromium");
        let (code, _, err) = run_cli(&dir, &["login", "https://example.com", "--bogus"]);
        assert_eq!(code, EXIT_USAGE);
        assert!(err.contains("unknown flag"));
        let (code, _, err) = run_cli(&dir, &[]);
        assert_eq!(code, EXIT_USAGE);
        assert!(err.contains("usage: h-agent auth browser"));
        let (code, out, _) = run_cli(&dir, &["login", "--help"]);
        assert_eq!(code, EXIT_OK);
        assert!(out.contains("usage: h-agent auth browser login"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
