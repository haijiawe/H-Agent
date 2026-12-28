//! HTTP and WebSocket over the append-only session log.
//!
//! Layer L3. The public boundary between this crate and the runner is frozen in
//! [`api`]; W4 implements the server behind it. The Go oracle is
//! `forge-go/internal/server` and the wire contract is `docs/contracts/api.md`.

#![forbid(unsafe_op_in_unsafe_fn)]
// The frozen `api` boundary defines the runner factory as an inline
// `Option<Arc<dyn Fn(&str) -> Arc<dyn TurnRunner> + Send + Sync>>`. Reshaping
// that type into an alias would change the public contract, so allow Clippy's
// style lint at the crate root instead of touching the frozen file.
#![allow(clippy::type_complexity)]

/// Two folds of one session log for the browser: its current plan and what each
/// tool call actually did. Both handlers live in `server.rs`; this module owns
/// only the reading and the folding. Private for the same reason as `goal_route`:
/// wire shapes for routes, not part of this crate's boundary.
#[path = "session/activity_route.rs"]
mod activity_route;
pub mod api;
/// What this build was configured with: tools, event types, routes, and
/// capabilities. Public because a client that wants to know what the build
/// serves should not have to read `server.rs`.
#[path = "admin/capabilities.rs"]
pub mod capabilities;
/// Prompt and team control. Public because `h-agent-cli` implements the
/// process-spawning half and hands it to [`api::Options`].
#[path = "collaboration/control_route.rs"]
pub mod control_route;
/// The last `h-agent verify` and `h-agent pr` reports recorded for one session.
/// Private: a wire shape for one route, not part of this crate's boundary.
#[path = "delivery/delivery_route.rs"]
mod delivery_route;
/// Read-only desktop preview: the primary monitor and the computer tool's
/// pointer activity. Public because `h-agent-cli` implements
/// [`desktop_route::Source`] and hands it over in [`api::Options`].
#[path = "admin/desktop_route.rs"]
pub mod desktop_route;
/// Per-route write budget. Public because the HTTP layer owns it and tests use it.
#[path = "http/diagnostic.rs"]
mod diagnostic;
/// The environment report from `h-agent doctor`, produced by a CLI-installed
/// handle. Public because the trait is implemented outside this crate.
#[path = "admin/doctor_route.rs"]
pub mod doctor_route;
/// Choosing a workspace folder with the platform's own dialog. Public because
/// `h-agent-cli` implements [`folder_route::Admin`] and hands it over in
/// [`api::Options`]; this crate only owns the two routes and their wire shape.
#[path = "admin/folder_route.rs"]
pub mod folder_route;
/// One session's goal, folded from its log for `GET /api/sessions/{id}/goal`.
/// Private for the same reason as `teams`: a wire shape for one route, not
/// part of this crate's boundary.
#[path = "session/goal_route.rs"]
mod goal_route;
/// One session's durable input queues, folded from `agent/inbox`. Private: a
/// wire shape for one route, not part of this crate's public boundary.
#[path = "session/inbox_route.rs"]
mod inbox_route;
/// The session index behind `h-agent index`, produced by a CLI-installed handle.
/// Public for the same reason as `doctor_route`.
#[path = "admin/index_route.rs"]
pub mod index_route;
/// The project knowledge index: one lexical search over workspace docs, skill
/// instructions and past session transcripts, with a citable anchor per hit.
/// Public because the model-facing `knowledge_search` tool in `h-agent-cli`
/// reads through it and must not invent a second scorer.
#[path = "knowledge/knowledge_index.rs"]
pub mod knowledge_index;
/// Workspace worktrees and pre-edit checkpoints. Public because `h-agent-cli`
/// implements the process-spawning half and hands it to [`api::Options`].
#[path = "workspace/maintenance_route.rs"]
pub mod maintenance_route;
/// The one lexical scorer and the "why recall" explanation. Public because the
/// model-facing recall (`h-agent-cli`) and the panel route must rank with the
/// same terms; a second copy would make the explanation disagree with recall.
#[path = "knowledge/memory_recall.rs"]
pub mod memory_recall;
/// The cross-session memory store and the two routes over it. Public because
/// the model-facing `memory` tool in `h-agent-cli` must read and append the same
/// file; a tool with its own copy would be a second source of truth.
#[path = "knowledge/memory_route.rs"]
pub mod memory_route;
/// The models this workspace has actually seen, read from session log headers.
/// Private: a wire shape for one route, not part of this crate's boundary.
#[path = "admin/model_route.rs"]
mod model_route;
/// Product-level periphery routes (webhooks, IM bridges, read-only shares,
/// voice input, connectors and dynamic UI plugin assets), implemented outside
/// this crate and plugged in through [`api::Options::periphery_admin`].
pub mod periphery;
/// The files the model handed over with `present`, read from the manifest the
/// tool appends to. Private for the same reason as `teams` and `goal_route`.
#[path = "delivery/present_route.rs"]
mod present_route;
/// The model line this process started with, as a snapshot the CLI builds.
/// Public because `h-agent-cli` fills these types before handing them to
/// [`api::Options`]; the HTTP layer only serialises them.
#[path = "admin/providers_route.rs"]
pub mod providers_route;
#[path = "http/ratelimit.rs"]
pub mod ratelimit;
/// Where one session's last turn stopped, folded from its log for
/// `GET /api/sessions/{id}/recovery`. Private for the same reason as
/// `goal_route`: a wire shape for one route, not part of this crate's boundary.
#[path = "session/recovery_route.rs"]
mod recovery_route;
/// The failure vocabulary shared by the control and maintenance routes.
#[path = "route_problem.rs"]
mod route_problem;
/// The HTTP surface as a table, so `capabilities` can print it and a test can
/// walk it. Public: a client that wants to know what this build serves should
/// not have to read `server.rs`.
#[path = "http/routes.rs"]
pub mod routes;
/// Scheduled tasks as a read-only wire value. Private like `teams` and
/// `present_route`: one route's shape, not part of this crate's boundary.
#[path = "session/schedule_route.rs"]
mod schedule_route;
/// Cross-session message search over every `sessions/*.jsonl`. Private for the
/// same reason as `teams`: it reads a format another crate owns, so the shape
/// here is one route's answer and not part of this crate's boundary.
#[path = "knowledge/search_route.rs"]
mod search_route;
/// The HTTP/1.1 listener, request dispatch, and WebSocket upgrade handshake.
/// Public because callers embed the server through [`Server`].
#[path = "http/server.rs"]
pub mod server;
#[path = "collaboration/subagent_route.rs"]
mod subagent_route;
/// Reads the boards `h-agent team run` leaves in the data dir. Private: it is
/// a wire shape for one route, not part of this crate's public boundary.
#[path = "collaboration/teams.rs"]
mod teams;
/// Token and context totals read off one session log. Private: a wire shape for
/// one route, not part of this crate's boundary.
#[path = "session/usage_route.rs"]
mod usage_route;
/// The subagent tree of one session joined with each child's timing. Private:
/// a wire shape for one route, not part of this crate's boundary.
#[path = "admin/wizard_route.rs"]
pub mod wizard_route;
/// The workspace a session was started in: list, read, diff, search, save and
/// revert. Public because `h-agent web --ssh-fs` implements
/// [`workspace_route::WorkspaceBackend`] in the CLI and hands it to
/// [`api::Options`]; the local functions stay here so a server without that
/// backend behaves exactly as before.
#[path = "workspace/workspace_route.rs"]
pub mod workspace_route;
/// The hand-written RFC 6455 frame layer. Private: only `server.rs` speaks it,
/// and the handshake remains with the `Server` state that accepts the socket.
#[path = "http/ws.rs"]
mod ws;

pub use api::{
    Call, CancelToken, DeltaSink, EventWriter, Options, Reply, StaticSource, SteeringSource,
    TurnContext, TurnRunner,
};
pub use capabilities::{Entry, Report};
pub use providers_route::{
    Account as ProviderAccount, Admin, AdminError, AdminErrorKind, AdminHandle, CatalogModel,
    CatalogReply, CatalogRequest, DefaultsReply, DefaultsRequest, KeyRequest, Line as ProviderLine,
    ModelDefaults, Mutation, OAuthRequest, OAuthStart, OAuthStatus, Report as ProviderReport,
    Route as ProviderRoute, SelectRequest,
};
pub use ratelimit::{RateLimit, RateLimiter};
pub use routes::{Route, ROUTES};
pub use server::{OpenTurn, Server, WS_SUBPROTOCOL};
