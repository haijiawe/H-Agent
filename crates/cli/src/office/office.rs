//! What this machine can do with documents.
//!
//! DOCX, XLSX and PPTX writing and reading are compiled into `h-agent office`
//! as native OOXML code; PPTX writing covers title-and-bullet decks, and PPTX
//! reading returns every text run on every slide. The only external document
//! program left is LibreOffice, and it is a converter, not a generator. The
//! probe below therefore reports the native formats as ready without starting
//! Python, and spends its deadline on the one thing that can actually be
//! absent: `soffice`.
//!
//! The rule this module exists to keep: **a probe that cannot answer says
//! `unknown`, never `missing`, and never blocks.** `h-agent doctor` is what an
//! operator runs when the machine is already misbehaving, so a probe that waits
//! forever would turn one diagnosis into a second outage.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The deadline for the converter. Generous enough for a cold start on a loaded
/// box, short enough that a hung shim is noticed while the operator is still
/// looking at the command they just typed.
const PER_PROBE: Duration = Duration::from_secs(3);

/// The deadline for the whole probe, so `doctor` stays bounded.
const TOTAL_BUDGET: Duration = Duration::from_secs(6);

/// How often the wait loop looks at the child.
const POLL: Duration = Duration::from_millis(10);

/// What one probe found. `Unknown` is a first-class answer: it is the honest
/// report of a timeout or a launcher that could not start, and it must never be
/// collapsed into `Missing`, which would claim a fact nobody established.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Capability {
    /// Available; the string names what provides it.
    Ready(String),
    /// Probed and absent.
    Missing,
    /// Not decided, with the reason (a timeout, a launcher that would not start).
    Unknown(String),
}

impl Capability {
    pub fn is_ready(&self) -> bool {
        matches!(self, Capability::Ready(_))
    }

    fn label(&self) -> String {
        match self {
            Capability::Ready(detail) => detail.clone(),
            Capability::Missing => "missing".to_string(),
            Capability::Unknown(why) => format!("unknown ({why})"),
        }
    }
}

/// What this machine can do with documents.
#[derive(Debug, Clone)]
pub struct Availability {
    /// `.docx` write and read, compiled into this binary.
    pub docx: Capability,
    /// `.xlsx` write and read, compiled into this binary.
    pub xlsx: Capability,
    /// `.pptx` title-and-bullet write and text read, compiled into this binary.
    pub pptx: Capability,
    /// PDF/ODT conversion via LibreOffice (`soffice`).
    pub convert: Capability,
}

impl Availability {
    /// One line for the doctor table: every capability, ready or not.
    pub fn summary(&self) -> String {
        format!(
            "docx={} xlsx={} pptx={} convert={}",
            self.docx.label(),
            self.xlsx.label(),
            self.pptx.label(),
            self.convert.label()
        )
    }

    /// The capabilities that were probed and found absent.
    pub fn absent(&self) -> Vec<&'static str> {
        self.named()
            .into_iter()
            .filter(|(_, capability)| matches!(capability, Capability::Missing))
            .map(|(name, _)| name)
            .collect()
    }

    /// The capabilities no probe could decide, with the reason.
    pub fn undecided(&self) -> Vec<(&'static str, String)> {
        self.named()
            .into_iter()
            .filter_map(|(name, capability)| match capability {
                Capability::Unknown(why) => Some((name, why.clone())),
                _ => None,
            })
            .collect()
    }

    /// The four capabilities under the names the report uses.
    pub fn named(&self) -> Vec<(&'static str, &Capability)> {
        vec![
            ("docx", &self.docx),
            ("xlsx", &self.xlsx),
            ("pptx", &self.pptx),
            ("convert", &self.convert),
        ]
    }

    /// The sentence to show the user when conversion is not there.
    ///
    /// Native formats are never part of the refusal: they do not depend on an
    /// external program. The remedy names only what would actually change the
    /// answer, so a machine with native Office and no LibreOffice is told to
    /// install LibreOffice for conversion, not to install a Python library it
    /// no longer needs.
    pub fn refusal(&self) -> Option<String> {
        let mut needed: Vec<String> = Vec::new();
        for name in self.absent() {
            match name {
                "docx" => needed.push("docx (native build missing)".to_string()),
                "xlsx" => needed.push("xlsx (native build missing)".to_string()),
                "pptx" => needed.push("pptx (native build missing)".to_string()),
                "convert" => needed.push("format conversion (LibreOffice soffice)".to_string()),
                other => needed.push(other.to_string()),
            }
        }
        for (name, why) in self.undecided() {
            needed.push(format!("{name} (could not be probed: {why})"));
        }
        if needed.is_empty() {
            return None;
        }
        let remedy = if matches!(self.convert, Capability::Missing) {
            "install LibreOffice for format conversion; native DOCX/XLSX/PPTX support still works"
        } else {
            "retry the probe, or run the command yourself, to find out"
        };
        Some(format!(
            "unavailable on this machine: {}. {}; say so instead of writing an empty file.",
            needed.join(", "),
            sentence_case(remedy)
        ))
    }
}

/// Capitalises the first character of a sentence assembled from fragments.
fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Probe the converter once. Native formats are compiled in, so they are ready
/// by construction; only `soffice` needs a process.
pub fn probe() -> Availability {
    let deadline = Instant::now() + TOTAL_BUDGET;
    Availability {
        docx: Capability::Ready("native".to_string()),
        xlsx: Capability::Ready("native".to_string()),
        pptx: Capability::Ready("native".to_string()),
        convert: probe_convert(deadline),
    }
}

/// What running one child produced. Three outcomes, because "it did not answer"
/// and "it is not installed" are different facts and only one of them is
/// evidence that something is missing.
#[derive(Debug)]
enum Run {
    /// The child exited; this is its collected stdout.
    Exited(String),
    /// The child was still running at the deadline and was killed.
    Timeout(Duration),
    /// The child never started.
    Failed(std::io::Error),
}

impl Run {
    /// Whether this outcome leaves the question unanswered.
    ///
    /// A program that is not installed is a *negative* answer, not an undecided
    /// one; anything else (permission denied, a corrupt image, a timeout) means
    /// something is there that could not be asked, and that is `unknown`.
    fn undecided(&self) -> Option<String> {
        match self {
            Run::Exited(_) => None,
            Run::Timeout(limit) => Some(format!("timed out after {}s", limit.as_secs())),
            Run::Failed(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Run::Failed(err) => Some(err.to_string()),
        }
    }
}

/// LibreOffice as the conversion fallback, probed by running it.
fn probe_convert(deadline: Instant) -> Capability {
    let Some(limit) = budget(deadline) else {
        return Capability::Unknown("no probe time left".to_string());
    };
    let mut undecided: Option<String> = None;
    for candidate in soffice_candidates() {
        let display = candidate.display().to_string();
        let mut command = Command::new(&candidate);
        // `--version` and nothing else: a bare `soffice` opens the GUI and waits
        // for a user who is not there.
        command.arg("--version");
        match run_capped(command, limit) {
            Run::Exited(text) => match text.lines().map(str::trim).find(|line| !line.is_empty()) {
                Some(first) => return Capability::Ready(first.to_string()),
                None => {
                    undecided.get_or_insert_with(|| format!("{display}: printed no version"));
                }
            },
            other => {
                if let Some(why) = other.undecided() {
                    undecided.get_or_insert_with(|| format!("{display}: {why}"));
                }
            }
        }
    }
    match undecided {
        Some(why) => Capability::Unknown(why),
        None => Capability::Missing,
    }
}

/// Find a working `soffice` binary without starting a GUI. Mirrors the probe
/// order (`PATH` first, then conventional install locations); a candidate that
/// does not answer `--version` is skipped. Used by the `office_render` and
/// `office_recalculate` tools.
pub fn find_soffice() -> Option<PathBuf> {
    for candidate in soffice_candidates() {
        let mut command = Command::new(&candidate);
        command.arg("--version");
        if let Run::Exited(text) = run_capped(command, PER_PROBE) {
            if text.lines().any(|line| !line.trim().is_empty()) {
                return Some(candidate);
            }
        }
    }
    None
}

/// `soffice` on `PATH`, then the conventional install locations on platforms
/// whose installers do not add it there.
///
/// This is the one place a path is guessed, and it is only a *candidate*: it is
/// run before it is believed, so a guessed path that is wrong costs a failed
/// spawn and nothing else.
fn soffice_candidates() -> Vec<PathBuf> {
    #[cfg(any(windows, target_os = "macos"))]
    {
        let mut candidates = vec![PathBuf::from("soffice")];
        #[cfg(windows)]
        {
            for variable in ["ProgramFiles", "ProgramFiles(x86)"] {
                if let Some(base) = std::env::var_os(variable) {
                    candidates.push(
                        PathBuf::from(base)
                            .join("LibreOffice")
                            .join("program")
                            .join("soffice.exe"),
                    );
                }
            }
        }
        #[cfg(target_os = "macos")]
        candidates.push(PathBuf::from(
            "/Applications/LibreOffice.app/Contents/MacOS/soffice",
        ));
        candidates
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        vec![PathBuf::from("soffice")]
    }
}

/// The timeout left for one probe, or `None` when the budget is spent.
fn budget(deadline: Instant) -> Option<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left < Duration::from_millis(50) {
        None
    } else {
        Some(left.min(PER_PROBE))
    }
}

/// Run a child with a deadline, killing it when the deadline passes.
fn run_capped(mut command: Command, limit: Duration) -> Run {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => return Run::Failed(err),
    };
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let mut bytes = Vec::new();
                if let Some(mut pipe) = child.stdout.take() {
                    let _ = pipe.read_to_end(&mut bytes);
                }
                return Run::Exited(String::from_utf8_lossy(&bytes).into_owned());
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Run::Timeout(limit);
            }
            Ok(None) => std::thread::sleep(POLL),
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Run::Failed(err);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn availability(convert: Capability) -> Availability {
        Availability {
            docx: Capability::Ready("native".to_string()),
            xlsx: Capability::Ready("native".to_string()),
            pptx: Capability::Ready("native".to_string()),
            convert,
        }
    }

    #[test]
    fn native_formats_are_ready_and_only_conversion_can_be_missing() {
        let availability = availability(Capability::Missing);
        assert_eq!(availability.absent(), vec!["convert"]);
        assert!(availability
            .summary()
            .starts_with("docx=native xlsx=native"));
        assert!(availability.summary().contains("pptx=native"));
        assert!(availability.undecided().is_empty());
    }

    #[test]
    fn a_ready_converter_has_nothing_to_refuse() {
        let availability = availability(Capability::Ready("LibreOffice 25".to_string()));
        assert!(availability.absent().is_empty());
        assert!(availability.undecided().is_empty());
        assert!(availability.refusal().is_none());
    }

    #[test]
    fn an_undecided_converter_is_not_reported_as_missing() {
        let availability = availability(Capability::Unknown("timed out after 3s".to_string()));
        assert!(availability.absent().is_empty());
        assert_eq!(
            availability.undecided(),
            vec![("convert", "timed out after 3s".to_string())]
        );
        let refusal = availability.refusal().expect("a refusal");
        assert!(refusal.contains("could not be probed"), "{refusal}");
        assert!(!refusal.contains("pip install"), "{refusal}");
    }

    #[test]
    fn the_refusal_names_only_libreoffice_and_never_python() {
        let refusal = availability(Capability::Missing)
            .refusal()
            .expect("a refusal");
        assert!(refusal.contains("LibreOffice"), "{refusal}");
        assert!(!refusal.contains("python"), "{refusal}");
        assert!(!refusal.contains("openpyxl"), "{refusal}");
        assert!(!refusal.contains("python-docx"), "{refusal}");
    }

    #[test]
    fn a_program_that_is_not_installed_is_missing_not_unknown() {
        let run = run_capped(
            Command::new("agent-office-program-that-does-not-exist"),
            Duration::from_secs(1),
        );
        assert!(matches!(run, Run::Failed(_)));
        assert!(run.undecided().is_none());
    }

    #[test]
    fn probing_this_machine_terminates_with_an_answer() {
        let availability = probe();
        assert!(availability.docx.is_ready());
        assert!(availability.xlsx.is_ready());
        assert!(availability.pptx.is_ready());
    }
}
