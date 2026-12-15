//! Host adapters for the reusable runtime.
//!
//! The runtime deliberately does not know how the CLI stores MCP OAuth tokens,
//! opens a browser, or prints diagnostics. This module is where those product
//! decisions stay.

use wen_config::MCPOAuthConfig;
use wen_runtime::McpAuth;

/// `wen-cli`'s MCP OAuth implementation, injected into the runtime.
pub struct HostMcpAuth;

impl McpAuth for HostMcpAuth {
    fn access_token(
        &self,
        oauth: &MCPOAuthConfig,
        server: &str,
        data_dir: &str,
        ca_file: Option<&str>,
    ) -> std::result::Result<String, String> {
        crate::mcp_oauth::access_token(oauth, server, data_dir, ca_file)
    }
}
