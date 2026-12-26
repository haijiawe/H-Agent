//! Ordered provider fallback.
//!
//! A route is tried when the previous one fails. The first attempt is allowed
//! to fail while *opening* a stream; after that a route may also fail before it
//! has produced any delta. A stream that already emitted a delta is never
//! replayed: the consumer has seen part of the answer, and switching providers
//! there would duplicate or contradict it.
//!
//! The retry is deliberately not unbounded: each route gets one attempt per
//! turn, and the aggregate error lists every route that failed.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use h_agent_core::{Error, ErrorKind, Result};

use crate::{
    plan_routes, Delta, Provider, Request, RequestNeeds, RoutePlan, RouteProfile, RoutingPolicy,
    Stream,
};

/// One named route. `model` empty means "keep the request's model".
#[derive(Clone)]
pub struct Route {
    pub name: String,
    pub provider: Arc<dyn Provider>,
    pub model: String,
    /// Optional capability profile used when the fallback has a preflight
    /// policy. `None` means every required capability is unknown.
    pub profile: Option<RouteProfile>,
}

impl Route {
    pub fn new(name: impl Into<String>, provider: Arc<dyn Provider>) -> Self {
        Self {
            name: name.into(),
            provider,
            model: String::new(),
            profile: None,
        }
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    pub fn with_profile(mut self, profile: RouteProfile) -> Self {
        self.profile = Some(profile);
        self
    }
}

#[derive(Default)]
struct State {
    attempts: AtomicU64,
    last_route: Mutex<Option<String>>,
    last_errors: Mutex<Vec<String>>,
}

/// A provider that tries routes in order until one produces a usable stream.
/// A route that fails before its first delta is skipped like an open failure.
pub struct Fallback {
    routes: Vec<Route>,
    /// Optional preflight policy. `None` preserves the historical behaviour:
    /// every route is tried in order without capability filtering.
    policy: Option<RoutingPolicy>,
    state: Arc<State>,
}

impl Fallback {
    pub fn new(routes: Vec<Route>) -> Self {
        Self {
            routes,
            policy: None,
            state: Arc::new(State::default()),
        }
    }

    /// Enable explainable capability/privacy/budget preflight for every
    /// request. Without this opt-in, existing fallback semantics are unchanged.
    pub fn with_policy(mut self, policy: RoutingPolicy) -> Self {
        self.policy = Some(policy);
        self
    }

    pub fn policy(&self) -> Option<&RoutingPolicy> {
        self.policy.as_ref()
    }

    /// The preflight plan for one request, or `None` when no policy is set.
    pub fn route_plan(&self, request: &Request) -> Option<RoutePlan> {
        let policy = self.policy.as_ref()?;
        let profiles: Vec<RouteProfile> = self
            .routes
            .iter()
            .map(|route| route.profile.clone().unwrap_or_default())
            .collect();
        let candidates: Vec<(&str, &RouteProfile)> = self
            .routes
            .iter()
            .zip(profiles.iter())
            .map(|(route, profile)| (route.name.as_str(), profile))
            .collect();
        Some(plan_routes(
            &candidates,
            &RequestNeeds::from_request(request),
            policy,
        ))
    }

    /// Routes that are allowed to be attempted for this request. With a policy
    /// the list is filtered and ranked; rejected routes are never opened.
    fn candidates(&self, request: &Request) -> std::result::Result<Vec<Route>, String> {
        let Some(plan) = self.route_plan(request) else {
            return Ok(self.routes.clone());
        };
        if plan.ordered.is_empty() {
            return Err(plan.summary());
        }
        Ok(plan
            .ordered
            .iter()
            .filter_map(|index| self.routes.get(*index).cloned())
            .collect())
    }

    pub fn routes(&self) -> &[Route] {
        &self.routes
    }

    /// How many route attempts have been made. One open attempt per turn is the
    /// normal value; a higher number is evidence that fallback actually ran.
    pub fn attempts(&self) -> u64 {
        self.state.attempts.load(Ordering::Relaxed)
    }

    /// The route that opened the most recent stream, if any.
    pub fn last_route(&self) -> Option<String> {
        self.state
            .last_route
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
    }

    /// The failures from the most recent turn that needed more than one route.
    pub fn last_errors(&self) -> Vec<String> {
        self.state
            .last_errors
            .lock()
            .map(|errors| errors.clone())
            .unwrap_or_default()
    }
}

fn route_request(route: &Route, request: &Request) -> Request {
    let mut attempt = request.clone();
    if !route.model.trim().is_empty() {
        attempt.model = route.model.clone();
    }
    attempt
}

fn open_route(
    route: &Route,
    request: &Request,
    state: &State,
) -> std::result::Result<Box<dyn Stream>, String> {
    state.attempts.fetch_add(1, Ordering::Relaxed);
    match route.provider.stream(&route_request(route, request)) {
        Ok(stream) => {
            if let Ok(mut slot) = state.last_route.lock() {
                *slot = Some(route.name.clone());
            }
            Ok(stream)
        }
        Err(err) => Err(format!("{}: {}", route.name, err.message())),
    }
}

fn record_errors(state: &State, failures: &[String]) {
    if let Ok(mut slot) = state.last_errors.lock() {
        *slot = failures.to_vec();
    }
}

fn aggregate(failures: &[String]) -> Error {
    Error::new(
        ErrorKind::Invalid,
        format!(
            "llm: every fallback route failed ({}): {}",
            failures.len(),
            failures.join("; ")
        ),
    )
}

impl Provider for Fallback {
    fn stream(&self, req: &Request) -> Result<Box<dyn Stream>> {
        if self.routes.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "llm: fallback has no routes; refusing to guess a provider",
            ));
        }
        // Validate once against the request the caller wrote. A malformed turn
        // must not look like a provider outage and burn every route.
        req.validate()?;
        let candidates = match self.candidates(req) {
            Ok(candidates) => candidates,
            Err(summary) => {
                let failure = format!("preflight refused every route: {summary}");
                record_errors(&self.state, std::slice::from_ref(&failure));
                return Err(Error::new(ErrorKind::Invalid, format!("llm: {failure}")));
            }
        };
        let mut failures = Vec::new();
        for (index, route) in candidates.iter().enumerate() {
            match open_route(route, req, &self.state) {
                Ok(stream) => {
                    record_errors(&self.state, &failures);
                    return Ok(Box::new(FallbackStream {
                        request: req.clone(),
                        routes: candidates.clone(),
                        next: index + 1,
                        current: Some(stream),
                        current_route: route.name.clone(),
                        failures,
                        saw_delta: false,
                        state: Arc::clone(&self.state),
                    }));
                }
                Err(failure) => failures.push(failure),
            }
        }
        record_errors(&self.state, &failures);
        Err(aggregate(&failures))
    }
}

/// A stream that can move to the next route until the current one has emitted
/// something. Once a delta escapes, the stream is committed to its route.
struct FallbackStream {
    request: Request,
    routes: Vec<Route>,
    next: usize,
    current: Option<Box<dyn Stream>>,
    current_route: String,
    failures: Vec<String>,
    saw_delta: bool,
    state: Arc<State>,
}

impl FallbackStream {
    /// Try the remaining routes after the current one failed before any delta.
    fn advance(&mut self, cause: &Error) -> std::result::Result<(), Error> {
        self.failures
            .push(format!("{}: {}", self.current_route, cause.message()));
        while self.next < self.routes.len() {
            let route = self.routes[self.next].clone();
            self.next += 1;
            match open_route(&route, &self.request, &self.state) {
                Ok(stream) => {
                    if let Some(mut failed) = self.current.take() {
                        failed.close();
                    }
                    self.current = Some(stream);
                    self.current_route = route.name.clone();
                    record_errors(&self.state, &self.failures);
                    return Ok(());
                }
                Err(failure) => self.failures.push(failure),
            }
        }
        record_errors(&self.state, &self.failures);
        Err(aggregate(&self.failures))
    }
}

impl Stream for FallbackStream {
    fn recv(&mut self) -> Result<Option<Delta>> {
        loop {
            let outcome = match self.current.as_mut() {
                Some(stream) => stream.recv(),
                None => return Ok(None),
            };
            match outcome {
                Ok(Some(delta)) => {
                    if !delta.is_empty() {
                        self.saw_delta = true;
                    }
                    return Ok(Some(delta));
                }
                Ok(None) => return Ok(None),
                Err(err) => {
                    if self.saw_delta {
                        return Err(err);
                    }
                    // A new route is installed; read it now.
                    self.advance(&err)?;
                }
            }
        }
    }

    fn close(&mut self) {
        if let Some(stream) = self.current.as_mut() {
            stream.close();
        }
        self.current = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::AtomicUsize;

    use crate::{Delta, Message, Stream};

    struct Failing;
    impl Provider for Failing {
        fn stream(&self, _req: &Request) -> Result<Box<dyn Stream>> {
            Err(Error::new(ErrorKind::Io, "connection refused"))
        }
    }

    struct EmptyStream;
    impl Stream for EmptyStream {
        fn recv(&mut self) -> Result<Option<Delta>> {
            Ok(None)
        }
        fn close(&mut self) {}
    }

    struct Working {
        calls: Arc<AtomicUsize>,
        seen_model: Arc<Mutex<String>>,
    }
    impl Provider for Working {
        fn stream(&self, req: &Request) -> Result<Box<dyn Stream>> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            *self.seen_model.lock().expect("model") = req.model.clone();
            Ok(Box::new(EmptyStream))
        }
    }

    fn request() -> Request {
        Request {
            model: "primary-model".into(),
            messages: vec![Message::user("hello")],
            ..Request::default()
        }
    }

    #[test]
    fn falls_through_to_the_first_route_that_opens() {
        let calls = Arc::new(AtomicUsize::new(0));
        let model = Arc::new(Mutex::new(String::new()));
        let fallback = Fallback::new(vec![
            Route::new("dead", Arc::new(Failing)),
            Route::new(
                "backup",
                Arc::new(Working {
                    calls: Arc::clone(&calls),
                    seen_model: Arc::clone(&model),
                }),
            )
            .with_model("backup-model"),
        ]);
        let _stream = fallback.stream(&request()).expect("backup opens");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(*model.lock().expect("model"), "backup-model");
        assert_eq!(fallback.last_route().as_deref(), Some("backup"));
        assert_eq!(fallback.last_errors(), vec!["dead: connection refused"]);
    }

    #[test]
    fn retries_the_next_route_when_the_first_fails_before_any_delta() {
        struct CutProvider;
        impl Provider for CutProvider {
            fn stream(&self, _req: &Request) -> Result<Box<dyn Stream>> {
                Ok(Box::new(CutStream))
            }
        }
        struct CutStream;
        impl Stream for CutStream {
            fn recv(&mut self) -> Result<Option<Delta>> {
                Err(Error::new(ErrorKind::Io, "connection reset"))
            }
            fn close(&mut self) {}
        }
        struct Backup {
            calls: Arc<AtomicUsize>,
        }
        impl Provider for Backup {
            fn stream(&self, _req: &Request) -> Result<Box<dyn Stream>> {
                self.calls.fetch_add(1, Ordering::Relaxed);
                Ok(Box::new(OneDelta { sent: false }))
            }
        }
        struct OneDelta {
            sent: bool,
        }
        impl Stream for OneDelta {
            fn recv(&mut self) -> Result<Option<Delta>> {
                if self.sent {
                    Ok(None)
                } else {
                    self.sent = true;
                    Ok(Some(Delta {
                        text: "from backup".into(),
                        ..Delta::default()
                    }))
                }
            }
            fn close(&mut self) {}
        }

        let calls = Arc::new(AtomicUsize::new(0));
        let fallback = Fallback::new(vec![
            Route::new("dead", Arc::new(CutProvider)),
            Route::new(
                "backup",
                Arc::new(Backup {
                    calls: Arc::clone(&calls),
                }),
            ),
        ]);
        let mut stream = fallback.stream(&request()).expect("first route opens");
        let delta = stream.recv().expect("backup answers").expect("one delta");
        assert_eq!(delta.text, "from backup");
        assert!(stream.recv().expect("clean end").is_none());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(fallback.attempts(), 2);
        assert_eq!(fallback.last_route().as_deref(), Some("backup"));
        assert_eq!(fallback.last_errors(), vec!["dead: connection reset"]);
    }

    #[test]
    fn a_route_that_emitted_a_delta_is_never_replayed() {
        struct HalfProvider;
        impl Provider for HalfProvider {
            fn stream(&self, _req: &Request) -> Result<Box<dyn Stream>> {
                Ok(Box::new(HalfStream { sent: false }))
            }
        }
        struct HalfStream {
            sent: bool,
        }
        impl Stream for HalfStream {
            fn recv(&mut self) -> Result<Option<Delta>> {
                if self.sent {
                    Err(Error::new(ErrorKind::Io, "connection reset"))
                } else {
                    self.sent = true;
                    Ok(Some(Delta {
                        text: "partial".into(),
                        ..Delta::default()
                    }))
                }
            }
            fn close(&mut self) {}
        }
        struct MustNotOpen;
        impl Provider for MustNotOpen {
            fn stream(&self, _req: &Request) -> Result<Box<dyn Stream>> {
                panic!("a stream that already emitted must not be replayed")
            }
        }

        let fallback = Fallback::new(vec![
            Route::new("half", Arc::new(HalfProvider)),
            Route::new("backup", Arc::new(MustNotOpen)),
        ]);
        let mut stream = fallback.stream(&request()).expect("first route opens");
        assert_eq!(
            stream.recv().expect("first delta").expect("delta").text,
            "partial"
        );
        let err = stream.recv().expect_err("mid-stream failure is final");
        assert!(err.message().contains("connection reset"));
        assert_eq!(fallback.attempts(), 1, "no second route attempt");
    }

    #[test]
    fn no_routes_is_an_error_not_a_silent_default() {
        let fallback = Fallback::new(Vec::new());
        let err = match fallback.stream(&request()) {
            Ok(_) => panic!("must fail without routes"),
            Err(err) => err,
        };
        assert!(err.message().contains("no routes"), "{}", err.message());
    }

    #[test]
    fn preflight_skips_rejected_routes_without_opening_them() {
        use crate::{ContentPart, ModalitySupport, Privacy, Support};

        struct MustNotOpen;
        impl Provider for MustNotOpen {
            fn stream(&self, _req: &Request) -> Result<Box<dyn Stream>> {
                panic!("a route rejected by preflight must never be opened")
            }
        }

        let calls = Arc::new(AtomicUsize::new(0));
        let model = Arc::new(Mutex::new(String::new()));
        let cloud = Route::new("cloud", Arc::new(MustNotOpen))
            .with_profile(RouteProfile::wire("openai").with_privacy(Privacy::Cloud));
        let local = Route::new(
            "local",
            Arc::new(Working {
                calls: Arc::clone(&calls),
                seen_model: Arc::clone(&model),
            }),
        )
        .with_profile(RouteProfile {
            modalities: ModalitySupport {
                text: Support::Supported,
                image: Support::Supported,
                audio: Support::Supported,
                video: Support::Supported,
            },
            privacy: Privacy::LocalOnly,
            ..RouteProfile::default()
        });
        let mut req = request();
        req.messages[0]
            .parts
            .push(ContentPart::video("video/mp4", vec![1, 2]));
        let policy = RoutingPolicy {
            local_only: true,
            ..RoutingPolicy::strict()
        };
        let fallback = Fallback::new(vec![cloud, local]).with_policy(policy);
        let plan = fallback.route_plan(&req).expect("policy produces a plan");
        assert_eq!(plan.ordered, vec![1]);
        assert!(!plan.decisions[0].eligible);
        let _stream = fallback.stream(&req).expect("local route opens");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(fallback.attempts(), 1);
        assert_eq!(fallback.last_route().as_deref(), Some("local"));
    }

    #[test]
    fn preflight_refuses_a_text_route_for_video_and_explains_why() {
        use crate::{ContentPart, Privacy};

        let route = Route::new("text-only", Arc::new(Failing))
            .with_profile(RouteProfile::wire("openai").with_privacy(Privacy::Cloud));
        let mut req = request();
        req.messages[0]
            .parts
            .push(ContentPart::video("video/mp4", vec![1, 2]));
        let fallback = Fallback::new(vec![route]).with_policy(RoutingPolicy::strict());
        let err = match fallback.stream(&req) {
            Ok(_) => panic!("video must be refused on a text-only route"),
            Err(err) => err,
        };
        assert!(err.message().contains("preflight refused every route"));
        assert!(err.message().contains("modality video: unsupported"));
        assert_eq!(fallback.attempts(), 0, "no refused route was opened");
        assert!(fallback
            .last_errors()
            .iter()
            .any(|line| line.contains("video: unsupported")));
    }
}
