//! JSON shape for a roster team, shared by `h-agent expert list --json` and
//! `h-agent team list --json`.
//!
//! Field names are part of both commands' output contract; keeping one builder
//! stops the two listings from drifting apart.

pub(crate) fn entry(team: &h_agent_experts::Team) -> serde_json::Value {
    serde_json::json!({
        "slug": team.slug,
        "name": team.name,
        "description": team.description,
        "coordinator": team.coordinator,
        "members": team.members.iter().map(|member| serde_json::json!({
            "expert": member.expert,
            "duty": member.duty,
        })).collect::<Vec<_>>(),
        "path": team.path.to_string_lossy(),
    })
}
