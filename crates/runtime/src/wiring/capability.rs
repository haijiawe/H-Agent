//! One description of what a wired runtime can do.
//!
//! Registration, policy, the advertised catalog and the workbench allow-list
//! used to ask the same questions in separate places. A capability is the
//! common answer: its registered name, where it came from, whether it is in
//! the search long tail, and the fixed list of tools that are registered after
//! the workbench phase.

use crate::{bridges, wiring::MCP_NAME_PREFIX};

/// Where a tool came from, so callers can filter without name guessing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilitySource {
    Builtin,
    Bridge,
    Mcp,
    Plugin,
}

/// The public description of one registered tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityDescriptor {
    pub name: String,
    pub source: CapabilitySource,
    /// True when the tool exists in the registry but is hidden behind an on-demand
    /// layer instead of being sent in the request's `tools` array: `tool_search`
    /// in a search workbench, or `run_script` in PTC root mode.
    pub deferred: bool,
    /// The builtin policy class, when the tool is in the policy table.
    pub policy_class: Option<h_agent_tool::Class>,
}

impl CapabilityDescriptor {
    /// The default policy action for this capability under one sandbox mode,
    /// read from the same class table that builds the builtin policy rules.
    pub fn default_action(&self, mode: &str) -> Option<&'static str> {
        self.policy_class
            .and_then(|class| h_agent_tool::action_for(mode, class))
    }
}

/// Classify one registered tool name against the turn's visible `core` list.
pub fn describe(name: &str, search_core: Option<&[String]>) -> CapabilityDescriptor {
    let source = if name.starts_with(MCP_NAME_PREFIX) {
        CapabilitySource::Mcp
    } else if name.contains(bridges::PLUGIN_NAME_SEPARATOR) {
        CapabilitySource::Plugin
    } else if is_bridge_name(name) {
        CapabilitySource::Bridge
    } else {
        CapabilitySource::Builtin
    };
    let deferred = search_core
        .map(|core| !core.iter().any(|visible| visible == name))
        .unwrap_or(false);
    CapabilityDescriptor {
        name: name.to_string(),
        source,
        deferred,
        policy_class: policy_class(name),
    }
}

fn policy_class(name: &str) -> Option<h_agent_tool::Class> {
    h_agent_tool::declared_policy()
        .iter()
        .find(|(tool, _, _)| *tool == name)
        .map(|(_, class, _)| *class)
}

/// The live-control tools registered alongside `subagent`.
pub const SUBAGENT_CONTROL_NAMES: [&str; 4] = [
    h_agent_subagent::LIST_NAME,
    h_agent_subagent::WAIT_NAME,
    h_agent_subagent::SEND_NAME,
    h_agent_subagent::INTERRUPT_NAME,
];

fn is_bridge_name(name: &str) -> bool {
    name == bridges::EXPERT_TOOL_NAME
        || name == bridges::TEAM_TOOL_NAME
        || name == crate::wiring::SKILL_TOOL_NAME
        || name == h_agent_subagent::TOOL_NAME
        || SUBAGENT_CONTROL_NAMES.contains(&name)
}

/// Whether a registered tool belongs in the `search: true` long-tail catalog.
/// Internal gateway tools (`batch`, `tool_search`) are always visible through
/// the runtime instead of being listed as capabilities.
pub fn is_search_catalog_row(name: &str, search_core: &[String]) -> bool {
    if name == "batch" || name == "tool_search" {
        return false;
    }
    let descriptor = describe(name, Some(search_core));
    descriptor.deferred
        && !matches!(
            descriptor.source,
            CapabilitySource::Mcp | CapabilitySource::Plugin
        )
}
/// Tools that are registered after the workbench phase, so the allow-list
/// check has to count them as available before their constructors run.
///
/// This list is the one place the workbench phase learns those names; the
/// registration code reads the same constants from the subagent and bridge
/// modules.
pub fn late_tool_names(team_wanted: bool, subagent_enabled: bool) -> Vec<&'static str> {
    let mut names = Vec::new();
    if team_wanted {
        names.push(bridges::TEAM_TOOL_NAME);
    }
    if subagent_enabled {
        names.push(h_agent_subagent::TOOL_NAME);
        names.extend(SUBAGENT_CONTROL_NAMES);
    }
    names
}

/// Descriptors for every registered tool in name order.
pub fn describe_all(names: &[String], search_core: Option<&[String]>) -> Vec<CapabilityDescriptor> {
    describe_all_with_classes(names, search_core, |_| None)
}

/// Descriptors for every registered tool, with the class the host supplied
/// when it injected the tool through `BuildOptions::extra`.
///
/// The builtin table cannot know a host-added tool's name, so without this
/// lookup its descriptor would report `policy_class: None` while execution
/// already gates it by the class it was registered with. Only names still
/// present in `names` are described, so a tool filtered out by the workbench
/// disappears from the list as well.
pub fn describe_all_with_classes<F>(
    names: &[String],
    search_core: Option<&[String]>,
    class_of: F,
) -> Vec<CapabilityDescriptor>
where
    F: Fn(&str) -> Option<h_agent_tool::Class>,
{
    let mut out: Vec<CapabilityDescriptor> = names
        .iter()
        .map(|name| {
            let mut descriptor = describe(name, search_core);
            if let Some(class) = class_of(name) {
                descriptor.policy_class = Some(class);
            }
            descriptor
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_sources_and_defers_only_the_long_tail() {
        let core = vec!["fs_read".to_string(), "tool_search".to_string()];
        let names = vec![
            "fs_read".to_string(),
            "grep".to_string(),
            "mcp__x__tool".to_string(),
            "acme.plugin".to_string(),
            "subagent".to_string(),
            "team".to_string(),
        ];
        let rows = describe_all(&names, Some(&core));
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].name, "acme.plugin");
        assert_eq!(rows[0].source, CapabilitySource::Plugin);
        let read = rows
            .iter()
            .find(|row| row.name == "fs_read")
            .expect("fs_read");
        assert!(!read.deferred);
        let grep = rows.iter().find(|row| row.name == "grep").expect("grep");
        assert!(grep.deferred);
        let read_class = rows
            .iter()
            .find(|row| row.name == "fs_read")
            .expect("fs_read")
            .policy_class;
        assert_eq!(read_class, Some(h_agent_tool::Class::Read));
        let read = rows
            .iter()
            .find(|row| row.name == "fs_read")
            .expect("fs_read");
        assert_eq!(
            read.default_action("read-only"),
            Some(h_agent_tool::ACTION_ALLOW)
        );
        let mcp = rows
            .iter()
            .find(|row| row.name == "mcp__x__tool")
            .expect("mcp");
        assert_eq!(mcp.source, CapabilitySource::Mcp);
        let sub = rows
            .iter()
            .find(|row| row.name == "subagent")
            .expect("subagent");
        assert_eq!(sub.source, CapabilitySource::Bridge);
    }

    #[test]
    fn late_names_match_the_constructors_conditions() {
        assert_eq!(late_tool_names(true, true).len(), 6);
        assert_eq!(late_tool_names(false, false), Vec::<&str>::new());
        let names = late_tool_names(false, true);
        assert!(names.contains(&h_agent_subagent::WAIT_NAME));
        assert!(!names.contains(&bridges::TEAM_TOOL_NAME));
    }
}
