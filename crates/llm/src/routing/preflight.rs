//! Explainable route preflight before a model request is sent.
//!
//! Capability checks are deliberately three-state: `Supported`, `Unsupported`
//! and `Unknown`. An empty model catalogue means "not published", never
//! "supported". A request is only routed to a candidate when every hard
//! requirement passes, or when the caller has explicitly allowed an unknown or
//! a documented substitution. The plan keeps a human-readable reason for every
//! accepted and rejected route so a fallback chain does not fail opaquely.

use crate::{ContentPart, ModelInfo, Request};

/// Whether a route is known to support one requirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Support {
    Supported,
    Unsupported,
    /// The provider or catalogue did not publish this fact.
    #[default]
    Unknown,
}

impl Support {
    pub fn as_str(self) -> &'static str {
        match self {
            Support::Supported => "supported",
            Support::Unsupported => "unsupported",
            Support::Unknown => "unknown",
        }
    }
}

/// Where the route runs relative to the local machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Privacy {
    /// The endpoint/model is declared to stay on this machine.
    LocalOnly,
    /// The route leaves the machine.
    Cloud,
    #[default]
    Unknown,
}

impl Privacy {
    pub fn as_str(self) -> &'static str {
        match self {
            Privacy::LocalOnly => "local-only",
            Privacy::Cloud => "cloud",
            Privacy::Unknown => "unknown",
        }
    }
}

/// Input modalities a model can consume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModalitySupport {
    pub text: Support,
    pub image: Support,
    pub audio: Support,
    pub video: Support,
}

impl ModalitySupport {
    fn state(&self, modality: Modality) -> Support {
        match modality {
            Modality::Text => self.text,
            Modality::Image => self.image,
            Modality::Audio => self.audio,
            Modality::Video => self.video,
        }
    }
}

/// One input modality.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modality {
    Text,
    Image,
    Audio,
    Video,
}

impl Modality {
    pub const ALL: [Modality; 4] = [
        Modality::Text,
        Modality::Image,
        Modality::Audio,
        Modality::Video,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Modality::Text => "text",
            Modality::Image => "image",
            Modality::Audio => "audio",
            Modality::Video => "video",
        }
    }
}

/// Modalities actually present in a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RequestNeeds {
    pub text: bool,
    pub image: bool,
    pub audio: bool,
    pub video: bool,
    pub tools: bool,
}

impl RequestNeeds {
    pub fn from_request(request: &Request) -> Self {
        let mut needs = Self {
            text: false,
            image: false,
            audio: false,
            video: false,
            tools: !request.tools.is_empty(),
        };
        for message in &request.messages {
            if !message.content.is_empty() || !message.tool_calls.is_empty() {
                needs.text = true;
            }
            for part in &message.parts {
                match part {
                    ContentPart::Text(_) => needs.text = true,
                    ContentPart::Image { .. } => needs.image = true,
                    ContentPart::Audio { .. } => needs.audio = true,
                    ContentPart::Video { .. } => needs.video = true,
                }
            }
        }
        if !needs.text && !needs.image && !needs.audio && !needs.video {
            needs.text = true;
        }
        needs
    }

    pub fn requires(&self, modality: Modality) -> bool {
        match modality {
            Modality::Text => self.text,
            Modality::Image => self.image,
            Modality::Audio => self.audio,
            Modality::Video => self.video,
        }
    }
}

/// What one route publishes about itself. Unknown is the default everywhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteProfile {
    pub modalities: ModalitySupport,
    pub tools: Support,
    pub structured_output: Support,
    pub privacy: Privacy,
    /// Context window in tokens; zero means unknown.
    pub context_window: u64,
    /// Input price in micro-units per million tokens; `None` means unknown.
    pub input_cost_per_million_micros: Option<u64>,
}

impl Default for RouteProfile {
    fn default() -> Self {
        Self {
            modalities: ModalitySupport::default(),
            tools: Support::Unknown,
            structured_output: Support::Unknown,
            privacy: Privacy::Unknown,
            context_window: 0,
            input_cost_per_million_micros: None,
        }
    }
}

impl RouteProfile {
    /// Project catalogue facts onto a profile. Missing `capabilities` stay
    /// `Unknown`: the catalogue only publishes positive facts.
    pub fn from_model_info(info: &ModelInfo) -> Self {
        let has = |keys: &[&str]| {
            info.capabilities
                .iter()
                .any(|value| keys.iter().any(|key| value.eq_ignore_ascii_case(key)))
        };
        Self {
            modalities: ModalitySupport {
                text: Support::Supported,
                image: if has(&["vision", "image-input"]) {
                    Support::Supported
                } else {
                    Support::Unknown
                },
                audio: if has(&["audio-input"]) {
                    Support::Supported
                } else {
                    Support::Unknown
                },
                video: if has(&["video-input"]) {
                    Support::Supported
                } else {
                    Support::Unknown
                },
            },
            tools: if has(&["tools"]) {
                Support::Supported
            } else {
                Support::Unknown
            },
            structured_output: if has(&["structured-output", "structured_outputs"]) {
                Support::Supported
            } else {
                Support::Unknown
            },
            ..Self::default()
        }
    }

    /// Structural facts implied by a wire dialect. They only claim what the
    /// wire itself can carry; model-level facts stay `Unknown` until supplied
    /// by a catalogue profile. In particular, inline video is structurally
    /// unsupported by OpenAI Chat, Responses and Anthropic Messages.
    pub fn wire(dialect: &str) -> Self {
        let mut profile = Self::default();
        profile.modalities.text = Support::Supported;
        match dialect.trim().to_ascii_lowercase().as_str() {
            "gemini" | "google" => {
                profile.modalities.image = Support::Supported;
                profile.modalities.audio = Support::Supported;
                profile.modalities.video = Support::Supported;
            }
            "anthropic" | "claude" => {
                profile.modalities.image = Support::Supported;
                profile.modalities.audio = Support::Unsupported;
                profile.modalities.video = Support::Unsupported;
            }
            "openai" | "responses" | "codex" => {
                profile.modalities.video = Support::Unsupported;
            }
            _ => {}
        }
        profile
    }

    pub fn with_privacy(mut self, privacy: Privacy) -> Self {
        self.privacy = privacy;
        self
    }

    pub fn with_context_window(mut self, tokens: u64) -> Self {
        self.context_window = tokens;
        self
    }

    pub fn with_input_cost(mut self, micros_per_million: u64) -> Self {
        self.input_cost_per_million_micros = Some(micros_per_million);
        self
    }
}

/// Policy for one preflight. The default fails closed on unsupported or
/// unknown required capabilities; a caller that wants the legacy "send an
/// omission note" behaviour must opt into it explicitly.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RoutingPolicy {
    /// Allow an `Unsupported` modality by sending it as an explicit omission
    /// note instead of refusing the request. Every such gap is recorded.
    pub allow_substitution: bool,
    /// Allow an `Unknown` modality/capability to proceed. It is still reported
    /// as unknown and is ranked after routes that are known to support it.
    pub allow_unknown_capabilities: bool,
    /// Refuse any route not declared `LocalOnly`.
    pub local_only: bool,
    /// Without a hard local-only requirement, prefer local-only routes first.
    pub prefer_local: bool,
    /// Reject routes whose published input price exceeds this. An unknown price
    /// is not treated as zero and is rejected when a budget is set.
    pub max_input_cost_per_million_micros: Option<u64>,
    /// Reject a route whose known context window is smaller than this.
    pub min_context_tokens: u64,
}

impl RoutingPolicy {
    /// Refuse unsupported and unknown required capabilities.
    pub fn strict() -> Self {
        Self::default()
    }

    /// Keep the historic behaviour: unsupported media is sent as an explicit
    /// omission note and catalogue unknowns are allowed. Privacy and budgets,
    /// when configured, still apply.
    pub fn permissive() -> Self {
        Self {
            allow_substitution: true,
            allow_unknown_capabilities: true,
            ..Self::default()
        }
    }
}

/// One candidate in input order, with the explanation and eligibility result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteDecision {
    pub name: String,
    pub eligible: bool,
    /// Ordered observations: modality, privacy, capability, budget, ranking.
    pub reasons: Vec<String>,
    /// Explicitly allowed substitutions (for example omitted video).
    pub substitutions: Vec<String>,
}

impl RouteDecision {
    /// One-line explanation used in aggregate errors.
    pub fn summary(&self) -> String {
        if self.reasons.is_empty() {
            self.name.clone()
        } else {
            format!("{}: {}", self.name, self.reasons.join("; "))
        }
    }
}

/// Result of preflighting all candidate routes for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePlan {
    /// Decisions in the caller's original candidate order.
    pub decisions: Vec<RouteDecision>,
    /// Indices into the original candidates, best first, eligible only.
    pub ordered: Vec<usize>,
}

impl RoutePlan {
    /// Explain why no route is eligible, or list rejected routes alongside the
    /// selected one.
    pub fn summary(&self) -> String {
        if self.decisions.is_empty() {
            return "no candidate routes were configured".to_string();
        }
        self.decisions
            .iter()
            .map(RouteDecision::summary)
            .collect::<Vec<_>>()
            .join(" | ")
    }

    pub fn selected_names<'a>(&self, names: &'a [&str]) -> Vec<&'a str> {
        self.ordered
            .iter()
            .filter_map(|index| names.get(*index).copied())
            .collect()
    }
}

struct Ranked {
    index: usize,
    rank: (usize, usize, usize, (usize, u64), usize),
}

fn modality_reason(
    modality: Modality,
    state: Support,
    policy: &RoutingPolicy,
    reasons: &mut Vec<String>,
    substitutions: &mut Vec<String>,
) -> bool {
    match state {
        Support::Supported => {
            reasons.push(format!("modality {}: supported", modality.as_str()));
            true
        }
        Support::Unsupported if policy.allow_substitution => {
            let note = format!(
                "modality {}: unsupported; allowed substitution is an explicit omission note",
                modality.as_str()
            );
            reasons.push(note.clone());
            substitutions.push(note);
            true
        }
        Support::Unsupported => {
            reasons.push(format!("modality {}: unsupported", modality.as_str()));
            false
        }
        Support::Unknown if policy.allow_unknown_capabilities => {
            reasons.push(format!(
                "modality {}: unknown (allowed by policy; not claimed as supported)",
                modality.as_str()
            ));
            true
        }
        Support::Unknown => {
            reasons.push(format!(
                "modality {}: unknown; cannot verify support",
                modality.as_str()
            ));
            false
        }
    }
}

fn capability_reason(
    capability: &str,
    state: Support,
    policy: &RoutingPolicy,
    reasons: &mut Vec<String>,
) -> bool {
    match state {
        Support::Supported => {
            reasons.push(format!("capability {capability}: supported"));
            true
        }
        Support::Unsupported => {
            reasons.push(format!("capability {capability}: unsupported"));
            false
        }
        Support::Unknown if policy.allow_unknown_capabilities => {
            reasons.push(format!(
                "capability {capability}: unknown (allowed by policy; not claimed as supported)"
            ));
            true
        }
        Support::Unknown => {
            reasons.push(format!(
                "capability {capability}: unknown; cannot verify support"
            ));
            false
        }
    }
}

fn unknown_count(profile: &RouteProfile, needs: &RequestNeeds) -> usize {
    let mut count = 0;
    for modality in Modality::ALL {
        if needs.requires(modality) && profile.modalities.state(modality) == Support::Unknown {
            count += 1;
        }
    }
    if needs.tools && profile.tools == Support::Unknown {
        count += 1;
    }
    count
}

fn evaluate(
    index: usize,
    name: &str,
    profile: &RouteProfile,
    needs: &RequestNeeds,
    policy: &RoutingPolicy,
) -> (RouteDecision, Option<Ranked>) {
    let mut reasons = Vec::new();
    let mut substitutions = Vec::new();
    let mut eligible = true;

    // 1. Modalities.
    for modality in Modality::ALL {
        if !needs.requires(modality) {
            continue;
        }
        let state = profile.modalities.state(modality);
        if !modality_reason(modality, state, policy, &mut reasons, &mut substitutions) {
            eligible = false;
        }
    }

    // 2. Privacy / data boundary.
    match profile.privacy {
        Privacy::LocalOnly => reasons.push("privacy: local-only".to_string()),
        Privacy::Cloud if policy.local_only => {
            reasons.push(
                "privacy: cloud route refused because the request requires local-only".to_string(),
            );
            eligible = false;
        }
        Privacy::Cloud => reasons.push("privacy: cloud".to_string()),
        Privacy::Unknown if policy.local_only => {
            reasons.push(
                "privacy: unknown route refused because local-only cannot be proven".to_string(),
            );
            eligible = false;
        }
        Privacy::Unknown => reasons.push("privacy: unknown".to_string()),
    }

    // 3. Required capabilities (tool calling when tools are present).
    if needs.tools && !capability_reason("tools", profile.tools, policy, &mut reasons) {
        eligible = false;
    }

    // 4. Budgets: context window and input price.
    if policy.min_context_tokens > 0 {
        if profile.context_window == 0 {
            if policy.allow_unknown_capabilities {
                reasons.push(format!(
                    "budget context: unknown; cannot verify the required {} tokens (allowed by policy)",
                    policy.min_context_tokens
                ));
            } else {
                reasons.push(format!(
                    "budget context: unknown; cannot verify the required {} tokens",
                    policy.min_context_tokens
                ));
                eligible = false;
            }
        } else if profile.context_window < policy.min_context_tokens {
            reasons.push(format!(
                "budget context: window {} is below required {}",
                profile.context_window, policy.min_context_tokens
            ));
            eligible = false;
        } else {
            reasons.push(format!(
                "budget context: window {} meets required {}",
                profile.context_window, policy.min_context_tokens
            ));
        }
    }
    if let Some(max) = policy.max_input_cost_per_million_micros {
        match profile.input_cost_per_million_micros {
            Some(cost) if cost <= max => {
                reasons.push(format!(
                    "budget cost: {cost} micros per million tokens is within {max}"
                ));
            }
            Some(cost) => {
                reasons.push(format!(
                    "budget cost: {cost} micros per million tokens exceeds {max}"
                ));
                eligible = false;
            }
            None => {
                reasons.push(format!(
                    "budget cost: unknown; an unknown price is not treated as zero under a {max} budget"
                ));
                eligible = false;
            }
        }
    }

    if !eligible {
        return (
            RouteDecision {
                name: name.to_string(),
                eligible: false,
                reasons,
                substitutions,
            },
            None,
        );
    }

    let privacy_rank = if policy.local_only {
        0
    } else if policy.prefer_local {
        match profile.privacy {
            Privacy::LocalOnly => 0,
            Privacy::Unknown => 1,
            Privacy::Cloud => 2,
        }
    } else {
        0
    };
    let cost_rank = match profile.input_cost_per_million_micros {
        Some(cost) => (0, cost),
        None => (1, 0),
    };
    let rank = (
        substitutions.len(),
        privacy_rank,
        unknown_count(profile, needs),
        cost_rank,
        index,
    );
    reasons.push(format!(
        "ranking: substitutions={}, privacy={}, unknown_capabilities={}, cost={}",
        substitutions.len(),
        privacy_rank,
        unknown_count(profile, needs),
        profile
            .input_cost_per_million_micros
            .map(|cost| format!("{cost} micros/million"))
            .unwrap_or_else(|| "unknown (sorted last)".to_string())
    ));
    (
        RouteDecision {
            name: name.to_string(),
            eligible: true,
            reasons,
            substitutions,
        },
        Some(Ranked { index, rank }),
    )
}

/// Evaluate and order candidate routes for one request. The function performs
/// no I/O and never calls a provider; the fallback layer decides how to handle
/// an empty `ordered` list.
pub fn plan_routes(
    candidates: &[(&str, &RouteProfile)],
    needs: &RequestNeeds,
    policy: &RoutingPolicy,
) -> RoutePlan {
    let mut decisions = Vec::with_capacity(candidates.len());
    let mut ranked = Vec::new();
    for (index, (name, profile)) in candidates.iter().enumerate() {
        let (decision, entry) = evaluate(index, name, profile, needs, policy);
        decisions.push(decision);
        if let Some(entry) = entry {
            ranked.push(entry);
        }
    }
    ranked.sort_by_key(|entry| entry.rank);
    RoutePlan {
        decisions,
        ordered: ranked.into_iter().map(|entry| entry.index).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Message, ToolSpec};

    fn text_only() -> RouteProfile {
        RouteProfile {
            modalities: ModalitySupport {
                text: Support::Supported,
                image: Support::Unknown,
                audio: Support::Unknown,
                video: Support::Unsupported,
            },
            tools: Support::Supported,
            ..RouteProfile::default()
        }
    }

    fn request() -> Request {
        Request {
            model: "m".to_string(),
            messages: vec![Message::user("hello")],
            ..Request::default()
        }
    }

    #[test]
    fn request_needs_reports_parts_and_tools() {
        let mut req = request();
        req.messages[0]
            .parts
            .push(ContentPart::video("video/mp4", vec![1, 2, 3]));
        req.messages[0]
            .parts
            .push(ContentPart::audio("audio/wav", vec![1]));
        req.tools.push(ToolSpec::of("t", "desc"));
        let needs = RequestNeeds::from_request(&req);
        assert!(needs.text && !needs.image && needs.audio && needs.video && needs.tools);
        assert!(needs.requires(Modality::Video));
        assert!(!needs.requires(Modality::Image));
    }

    #[test]
    fn text_route_refuses_video_unless_substitution_is_explicitly_allowed() {
        let mut req = request();
        req.messages[0]
            .parts
            .push(ContentPart::video("video/mp4", vec![1, 2]));
        let needs = RequestNeeds::from_request(&req);
        let profile = text_only();
        let candidates = [("text-only", &profile)];

        let strict = plan_routes(&candidates, &needs, &RoutingPolicy::strict());
        assert!(strict.ordered.is_empty());
        assert!(!strict.decisions[0].eligible);
        assert!(strict.decisions[0]
            .reasons
            .iter()
            .any(|reason| reason == "modality video: unsupported"));

        let mut policy = RoutingPolicy::permissive();
        policy.allow_unknown_capabilities = false;
        let allowed = plan_routes(&candidates, &needs, &policy);
        assert_eq!(allowed.ordered, vec![0]);
        assert_eq!(allowed.decisions[0].substitutions.len(), 1);
        assert!(allowed.decisions[0].substitutions[0].contains("omission note"));
    }

    #[test]
    fn local_only_request_never_selects_a_cloud_or_unknown_route() {
        let cloud = text_only().with_privacy(Privacy::Cloud);
        let unknown = text_only();
        let local = text_only().with_privacy(Privacy::LocalOnly);
        let candidates = [("cloud", &cloud), ("unknown", &unknown), ("local", &local)];
        let policy = RoutingPolicy {
            local_only: true,
            ..RoutingPolicy::default()
        };
        let plan = plan_routes(
            &candidates,
            &RequestNeeds::from_request(&request()),
            &policy,
        );
        assert_eq!(plan.ordered, vec![2]);
        assert!(plan.decisions[0]
            .reasons
            .iter()
            .any(|reason| reason.contains("requires local-only")));
        assert!(plan.decisions[1]
            .reasons
            .iter()
            .any(|reason| reason.contains("local-only cannot be proven")));
    }

    #[test]
    fn unknown_is_not_claimed_supported_and_can_be_refused() {
        let mut req = request();
        req.messages[0]
            .parts
            .push(ContentPart::image("image/png", vec![1, 2]));
        let needs = RequestNeeds::from_request(&req);
        let profile = text_only();
        let candidates = [("vision-unknown", &profile)];

        let strict = plan_routes(&candidates, &needs, &RoutingPolicy::strict());
        assert!(strict.ordered.is_empty());
        assert!(strict.decisions[0]
            .reasons
            .iter()
            .any(|reason| reason == "modality image: unknown; cannot verify support"));

        let permissive = plan_routes(&candidates, &needs, &RoutingPolicy::permissive());
        assert_eq!(permissive.ordered, vec![0]);
        assert!(permissive.decisions[0]
            .reasons
            .iter()
            .any(|reason| reason.contains("not claimed as supported")));
        assert!(permissive.decisions[0].substitutions.is_empty());
    }

    #[test]
    fn unsupported_tools_are_refused_when_the_request_has_tools() {
        let mut req = request();
        req.tools.push(ToolSpec::of("t", "desc"));
        let needs = RequestNeeds::from_request(&req);
        let mut profile = text_only();
        profile.tools = Support::Unsupported;
        let candidates = [("no-tools", &profile)];
        let plan = plan_routes(&candidates, &needs, &RoutingPolicy::strict());
        assert!(plan.ordered.is_empty());
        assert!(plan.decisions[0]
            .reasons
            .iter()
            .any(|reason| reason == "capability tools: unsupported"));
    }

    #[test]
    fn budget_rejects_over_price_and_unknown_price_but_orders_cheapest_first() {
        let needs = RequestNeeds::from_request(&request());
        let expensive = text_only()
            .with_privacy(Privacy::LocalOnly)
            .with_input_cost(500);
        let cheap = text_only()
            .with_privacy(Privacy::Cloud)
            .with_input_cost(100);
        let unknown = text_only().with_privacy(Privacy::LocalOnly);
        let candidates = [
            ("expensive", &expensive),
            ("unknown", &unknown),
            ("cheap", &cheap),
        ];

        let mut policy = RoutingPolicy::strict();
        policy.max_input_cost_per_million_micros = Some(300);
        let plan = plan_routes(&candidates, &needs, &policy);
        assert_eq!(plan.ordered, vec![2]);
        assert!(plan.decisions[0]
            .reasons
            .iter()
            .any(|reason| reason.contains("exceeds 300")));
        assert!(plan.decisions[1]
            .reasons
            .iter()
            .any(|reason| reason.contains("not treated as zero")));

        // Without a cost cap, cheaper wins before unknown; unknown is never
        // treated as free.
        let unconstrained = RoutingPolicy::strict();
        let ranked = plan_routes(&candidates, &needs, &unconstrained);
        assert_eq!(ranked.ordered, vec![2, 0, 1]);
    }

    #[test]
    fn substitutions_rank_after_fully_supported_routes() {
        let mut req = request();
        req.messages[0]
            .parts
            .push(ContentPart::video("video/mp4", vec![1]));
        let needs = RequestNeeds::from_request(&req);
        let text_only = text_only();
        let full = RouteProfile {
            modalities: ModalitySupport {
                text: Support::Supported,
                image: Support::Unknown,
                audio: Support::Unknown,
                video: Support::Supported,
            },
            ..text_only.clone()
        };
        let candidates = [("text", &text_only), ("video", &full)];
        let policy = RoutingPolicy::permissive();
        let plan = plan_routes(&candidates, &needs, &policy);
        assert_eq!(plan.ordered, vec![1, 0]);
        assert_eq!(plan.decisions[0].substitutions.len(), 1);
    }

    #[test]
    fn context_budget_checks_known_window_and_policy_for_unknown() {
        let needs = RequestNeeds::from_request(&request());
        let small = text_only().with_context_window(4_000);
        let large = text_only().with_context_window(32_000);
        let unknown = text_only();
        let candidates = [("small", &small), ("large", &large), ("unknown", &unknown)];
        let mut policy = RoutingPolicy::strict();
        policy.min_context_tokens = 8_000;
        let plan = plan_routes(&candidates, &needs, &policy);
        assert_eq!(plan.ordered, vec![1]);
        assert!(plan.decisions[0]
            .reasons
            .iter()
            .any(|reason| reason.contains("below required 8000")));
        assert!(plan.decisions[2]
            .reasons
            .iter()
            .any(|reason| reason.contains("cannot verify the required 8000")));
    }

    #[test]
    fn model_info_projection_only_claims_published_facts() {
        let empty = ModelInfo::default();
        let profile = RouteProfile::from_model_info(&empty);
        assert_eq!(profile.modalities.text, Support::Supported);
        assert_eq!(profile.modalities.image, Support::Unknown);
        assert_eq!(profile.modalities.audio, Support::Unknown);
        assert_eq!(profile.modalities.video, Support::Unknown);
        assert_eq!(profile.tools, Support::Unknown);
        assert_eq!(profile.privacy, Privacy::Unknown);

        let rich = ModelInfo {
            capabilities: vec![
                "tools".into(),
                "vision".into(),
                "audio-input".into(),
                "structured-output".into(),
            ],
            ..ModelInfo::default()
        };
        let profile = RouteProfile::from_model_info(&rich);
        assert_eq!(profile.modalities.image, Support::Supported);
        assert_eq!(profile.modalities.audio, Support::Supported);
        assert_eq!(profile.modalities.video, Support::Unknown);
        assert_eq!(profile.tools, Support::Supported);
        assert_eq!(profile.structured_output, Support::Supported);
    }

    #[test]
    fn wire_profiles_never_claim_video_on_text_dialects() {
        for dialect in ["openai", "responses", "anthropic"] {
            let profile = RouteProfile::wire(dialect);
            assert_eq!(profile.modalities.video, Support::Unsupported);
        }
        let gemini = RouteProfile::wire("gemini");
        assert_eq!(gemini.modalities.image, Support::Supported);
        assert_eq!(gemini.modalities.audio, Support::Supported);
        assert_eq!(gemini.modalities.video, Support::Supported);
        assert_eq!(gemini.privacy, Privacy::Unknown);
    }
}
