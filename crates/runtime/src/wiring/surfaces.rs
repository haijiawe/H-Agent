//! The optional capability surfaces: experts, skills and a workbench pack.
//!
//! These are the parts of `build` that can add a tool, narrow the registry, or
//! fail the build because an operator asked for a tool this build does not
//! provide. Keeping them out of the assembly body makes the order visible:
//! experts are scanned before a workbench can select them, skills are scanned
//! before a pack can narrow them, and the pack is applied before either bridge
//! hands the registry to a child.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use agent_experts::Set as ExpertSet;
use agent_skill::scan;
use agent_tool::{Registry, Rule, Tool, ACTION_ALLOW};

use crate::bridges;

use super::{restrict_skills, skill_tool, BuildOptions, Notes, SKILL_TOOL_NAME};

/// Scan the operator's expert roots and apply the workbench's expert selection.
///
/// The first root with experts wins. A later root is a note, not a merge: a
/// roster is an operator-authored namespace, and merging two would make a slug
/// resolve differently depending on which root happened to load.
pub(super) fn find_experts(options: &BuildOptions<'_>, notes: &mut Notes) -> Option<ExpertSet> {
    let mut expert_set: Option<ExpertSet> = None;
    let expert_roots: Vec<PathBuf> = options
        .cfg
        .expert_roots()
        .iter()
        .map(|root| PathBuf::from(root.trim()))
        .filter(|root| !root.as_os_str().is_empty())
        .collect();
    if !expert_roots.is_empty() {
        for root in &expert_roots {
            match agent_experts::scan(root) {
                Ok(set) => {
                    if set.is_empty() {
                        continue;
                    }
                    if expert_set.is_some() {
                        notes.push(format!(
                            "expert root {} ignored: the first roster with experts wins",
                            root.display()
                        ));
                    } else {
                        expert_set = Some(set);
                    }
                }
                Err(err) => notes.push(format!("expert roster {}: {err}", root.display())),
            }
        }
    }
    if let Some(pack) = options.workbench {
        if !pack.experts.is_empty() {
            if let Some(set) = expert_set.take() {
                for name in set.missing_experts(&pack.experts) {
                    notes.push(format!(
                        "workbench {:?}: expert {:?} is not installed",
                        pack.slug, name
                    ));
                }
                expert_set = Some(set.select_experts(&pack.experts));
            }
        }
    }
    expert_set
}

/// Register the single `expert` bridge when at least one expert is summonable.
pub(super) fn register_expert_tool(
    options: &BuildOptions<'_>,
    registry: &Arc<Registry>,
    bridge_rules: &mut Vec<Rule>,
    expert_set: &Option<ExpertSet>,
) {
    if let Some(set) = expert_set {
        if !bridges::expert_slugs(set).is_empty() {
            registry.register_arc(Arc::new(bridges::ExpertTool::new(
                set.clone(),
                options.limits,
            )));
            // Reading a roster touches nothing outside this process, so every
            // mode may do it. Without a rule the mode fallback decides, and in
            // `read-only` and `workspace-write` the fallback is `deny`: the tool
            // would be registered and unusable, which reads as a missing feature.
            bridge_rules.push(Rule::new(bridges::EXPERT_TOOL_NAME, "", ACTION_ALLOW));
        }
    }
}

/// Scan skill roots and register the single `skill` tool when the set is non-empty.
pub(super) fn add_skills(
    options: &BuildOptions<'_>,
    registry: &Arc<Registry>,
    bridge_rules: &mut Vec<Rule>,
    notes: &mut Notes,
) {
    let workspace = PathBuf::from(options.workspace.trim());
    let roots: Vec<PathBuf> = options
        .cfg
        .skill_roots_for(&workspace)
        .iter()
        .map(|root| PathBuf::from(root.as_str().trim()))
        .filter(|root| !root.as_os_str().is_empty())
        .collect();
    if options.cfg.skills.workspace_roots {
        // Said out loud, once per build: with this on, opening a repository can
        // add instructions to the tool set. The note names what was added, so a
        // surprising `skill` tool has a visible cause.
        for root in roots.iter().filter(|root| root.starts_with(&workspace)) {
            notes.push(format!(
                "skill: workspace root {} (skills.workspaceRoots)",
                root.display()
            ));
        }
    }
    if roots.is_empty() {
        return;
    }
    match scan(&roots) {
        Ok(set) => {
            let mut set = set;
            for warning in &set.warnings {
                notes.push(format!("skill: {warning}"));
            }
            for skipped in &set.skipped {
                notes.push(format!("skill skipped: {skipped}"));
            }
            if let Some(pack) = options.workbench {
                if !pack.skills.is_empty() {
                    for name in restrict_skills(&mut set, &pack.skills) {
                        notes.push(format!(
                            "workbench {:?}: skill {:?} is not installed",
                            pack.slug, name
                        ));
                    }
                }
            }
            if !set.skills.is_empty() {
                registry.register(skill_tool(set, options.limits));
                // The skill tool only reads the operator-configured skill
                // roots. Like memory, it must stay available in every
                // sandbox mode; without this rule the confined modes fall
                // through to `deny` and advertise a tool that cannot run.
                bridge_rules.push(Rule::new(SKILL_TOOL_NAME, "", ACTION_ALLOW));
            }
        }
        Err(err) => notes.push(format!("skill: scan: {}", err.message())),
    }
}

/// Apply the workbench allow list to the registry.
///
/// Returns the registry unchanged and `None` when there is no pack. With a pack,
/// the returned set is the operator's allow list after the `goal_end` exception;
/// the caller uses it again after the team and subagent bridges are built.
pub(super) fn apply_workbench(
    options: &BuildOptions<'_>,
    registry: Arc<Registry>,
    team_wanted: bool,
    notes: &mut Notes,
) -> agent_core::Result<(Arc<Registry>, Option<BTreeSet<String>>)> {
    let Some(pack) = options.workbench else {
        return Ok((registry, None));
    };
    let mut available = registry.names();
    // Two names are registered later, once the policy exists. They count as
    // available here so a pack may name them; the check at the end of `build`
    // catches the case where building one of them failed.
    if team_wanted {
        available.push(bridges::TEAM_TOOL_NAME.to_string());
    }
    if options.cfg.subagent.max_depth > 0 {
        available.push(agent_subagent::TOOL_NAME.to_string());
        // Registered alongside it, from the same runner, whenever the parent is
        // known: a pack that names `wait_agent` must not be told it is missing.
        available.push(agent_subagent::LIST_NAME.to_string());
        available.push(agent_subagent::WAIT_NAME.to_string());
        available.push(agent_subagent::SEND_NAME.to_string());
        available.push(agent_subagent::INTERRUPT_NAME.to_string());
    }
    available.sort();
    available.dedup();
    let missing = agent_workbench::missing_tools(pack, &available);
    if !missing.is_empty() {
        let listed = missing
            .iter()
            .map(|name| format!("{name:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        let message = if missing.len() == 1 {
            format!(
                "workbench {:?} requires tool {listed}, which this build does not provide",
                pack.slug
            )
        } else {
            format!(
                "workbench {:?} requires tools {listed}, which this build does not provide",
                pack.slug
            )
        };
        return Err(agent_core::Error::new(
            agent_core::ErrorKind::Invalid,
            message,
        ));
    }
    let mut keep = agent_workbench::effective_tools(pack, &available);
    // A pack may narrow MCP to a named set of servers. The connection phase has
    // already registered every configured server, so the filter is applied here,
    // before the registry is handed to team and subagent bridges. Empty means
    // every server, which is the pre-`mcp` behavior and what built-in packs rely on.
    if !pack.mcp.is_empty() && !pack.mcp.iter().any(|server| server == "*") {
        keep.retain(|name| {
            let Some(rest) = name.strip_prefix(super::MCP_NAME_PREFIX) else {
                return true;
            };
            rest.split_once("__")
                .map(|(server, _)| pack.mcp.iter().any(|allowed| allowed == server))
                .unwrap_or(true)
        });
    }
    // `goal_end` is how the model tells the goal loop it is finished. A pack
    // that forgot it would leave an open goal unable to close, so in goal
    // mode it is kept even when the allow list omitted it — and said out
    // loud, because a tool the pack did not ask for is the operator's business.
    if options.goal
        && !keep.iter().any(|name| name == "goal_end")
        && registry.lookup("goal_end").is_some()
    {
        keep.push("goal_end".to_string());
        notes.push(format!(
            "workbench {:?}: goal_end kept in goal mode although the pack did not list it",
            pack.slug
        ));
    }
    let allowed: BTreeSet<String> = keep.iter().cloned().collect();
    let kept: Vec<Arc<dyn Tool>> = keep
        .iter()
        .filter_map(|name| registry.lookup(name))
        .collect();
    let before = registry.len();
    if kept.len() != before {
        notes.push(format!(
            "workbench {:?}: {} of {} tools",
            pack.slug,
            kept.len(),
            before
        ));
        return Ok((Arc::new(Registry::new(kept)), Some(allowed)));
    }
    Ok((registry, Some(allowed)))
}
