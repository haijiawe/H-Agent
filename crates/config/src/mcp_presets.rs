//! Built-in MCP connector presets.
//!
//! Each preset is operator-facing configuration data, not a bundled OAuth
//! client: it names the provider's documented MCP endpoint, its documented
//! read-only and write tool lists, and leaves authorization to the existing
//! `mcp login` flow (`MCPOAuthConfig` discovery, token storage and loopback
//! callback). Installing read-only exposes only the documented read tools;
//! installing read-write exposes the server's advertised tools, auto-allows the
//! documented read tools and keeps every other tool on the approval path.

use crate::{MCPOAuthConfig, MCPServerConfig};

/// How much of a preset's remote surface one installed entry may expose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpPresetAccess {
    /// Only documented read-only tools are exposed.
    ReadOnly,
    /// All advertised tools are exposed; only documented read tools skip the
    /// approval prompt, writes and unclassified tools still ask.
    ReadWrite,
}

impl McpPresetAccess {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "read-only" | "readonly" => Some(Self::ReadOnly),
            "read-write" | "readwrite" => Some(Self::ReadWrite),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::ReadWrite => "read-write",
        }
    }
}

/// One built-in remote MCP connector preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct McpPreset {
    /// Stable identifier used by `h-agent mcp preset install <id>`.
    pub id: &'static str,
    pub title: &'static str,
    /// Coarse capability family: `email`, `calendar`, `contacts` or `productivity`.
    pub category: &'static str,
    pub description: &'static str,
    /// Provider's documented primary MCP endpoint.
    pub url: &'static str,
    pub docs_url: &'static str,
    /// Documented read-only remote tool names.
    pub read_tools: &'static [&'static str],
    /// Documented mutating remote tool names (send, change, delete, ...).
    pub write_tools: &'static [&'static str],
}

impl McpPreset {
    pub fn read_tools(&self) -> Vec<String> {
        self.read_tools
            .iter()
            .map(|tool| (*tool).to_string())
            .collect()
    }

    pub fn write_tools(&self) -> Vec<String> {
        self.write_tools
            .iter()
            .map(|tool| (*tool).to_string())
            .collect()
    }

    /// Build the config entry for this preset. `url` overrides the preset
    /// endpoint when non-empty; `client_id`/`client_secret` are copied into the
    /// entry's OAuth block when supplied (empty leaves metadata discovery and
    /// dynamic registration to `h-agent mcp login`).
    pub fn entry(
        &self,
        name: &str,
        access: McpPresetAccess,
        url: &str,
        client_id: &str,
        client_secret: &str,
    ) -> MCPServerConfig {
        let endpoint = if url.trim().is_empty() {
            self.url.to_string()
        } else {
            url.trim().to_string()
        };
        let read_tools = self.read_tools();
        let mut oauth = MCPOAuthConfig::default();
        if !client_id.trim().is_empty() {
            oauth.client_id = client_id.trim().to_string();
        }
        if !client_secret.trim().is_empty() {
            oauth.client_secret = client_secret.trim().to_string();
        }
        let (allowed_tools, denied_tools) = match access {
            McpPresetAccess::ReadOnly => (read_tools.clone(), self.write_tools()),
            McpPresetAccess::ReadWrite => (Vec::new(), Vec::new()),
        };
        MCPServerConfig {
            name: name.to_string(),
            transport: "http".into(),
            url: endpoint,
            allowed_tools,
            denied_tools,
            read_tools,
            oauth: Some(oauth),
            ..Default::default()
        }
    }
}

/// Built-in presets, in listing order. The tool lists follow Google Workspace's
/// published MCP tool reference (Gmail 30 tools, Calendar 9, People API 3).
pub const MCP_PRESETS: &[McpPreset] = &[
    McpPreset {
        id: "gws-gmail",
        title: "Gmail",
        category: "email",
        description: "Read, search and send mail through Google Workspace's hosted Gmail MCP server.",
        url: "https://gmailmcp.googleapis.com/mcp/v1",
        docs_url: "https://developers.google.com/workspace/gmail/api/reference/mcp",
        read_tools: &[
            "get_draft",
            "get_message",
            "get_thread",
            "list_drafts",
            "list_filters",
            "list_labels",
            "search_threads",
        ],
        write_tools: &[
            "apply_sensitive_message_label",
            "apply_sensitive_thread_label",
            "create_draft",
            "create_filter",
            "create_label",
            "forward",
            "label_message",
            "label_thread",
            "mark_message_spam",
            "mark_thread_spam",
            "reply",
            "send_message",
            "trash_message",
            "trash_thread",
            "unlabel_message",
            "unlabel_thread",
            "unmark_message_spam",
            "unmark_thread_spam",
            "untrash_message",
            "untrash_thread",
            "update_draft",
            "update_label",
            "update_message_labels",
        ],
    },
    McpPreset {
        id: "gws-calendar",
        title: "Google Calendar",
        category: "calendar",
        description: "List, search and change events on Google Calendar's hosted MCP server.",
        url: "https://calendarmcp.googleapis.com/mcp/v1",
        docs_url: "https://developers.google.com/workspace/calendar/api/v3/reference/mcp",
        read_tools: &[
            "get_event",
            "list_calendars",
            "list_events",
            "search_events",
            "suggest_time",
        ],
        write_tools: &[
            "create_event",
            "delete_event",
            "respond_to_event",
            "update_event",
        ],
    },
    McpPreset {
        id: "gws-contacts",
        title: "Google Contacts (People API)",
        category: "contacts",
        description: "Read the profile, personal contacts and directory people through Google's People API MCP server.",
        url: "https://people.googleapis.com/mcp/v1",
        docs_url: "https://developers.google.com/people/api/mcp",
        read_tools: &[
            "get_user_profile",
            "search_contacts",
            "search_directory_people",
        ],
        write_tools: &[],
    },
    McpPreset {
        id: "m365-workiq",
        title: "Microsoft 365 (Work IQ)",
        category: "productivity",
        description: "Read mail, calendar, contacts, files and chats across Microsoft 365 through Work IQ's single hosted MCP endpoint; requires a Work IQ-enabled tenant and delegated Entra sign-in.",
        url: "https://workiq.svc.cloud.microsoft/mcp",
        docs_url: "https://learn.microsoft.com/en-us/microsoft-365/copilot/extensibility/work-iq/mcp/overview",
        read_tools: &[
            "fetch",
            "fetch_blob",
            "call_function",
            "ask",
            "retrieve",
            "list_agents",
            "get_schema",
            "search_paths",
        ],
        write_tools: &[
            "create_entity",
            "update_entity",
            "delete_entity",
            "do_action",
        ],
    },
];

/// Look up a built-in preset by its stable id (trimmed, case-insensitive).
pub fn mcp_preset(id: &str) -> Option<&'static McpPreset> {
    let wanted = id.trim();
    MCP_PRESETS
        .iter()
        .find(|preset| preset.id.eq_ignore_ascii_case(wanted))
}
