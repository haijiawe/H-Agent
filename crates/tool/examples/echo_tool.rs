//! The smallest useful tool: one schema, one call branch, one registry entry.
//!
//! Run it with:
//!
//! ```text
//! cargo run -p agent-evolution-tool --example echo_tool
//! ```
//!
//! This example deliberately stops at the registry. A real builtin is wired in
//! `crates/tool/src/builtin/mod.rs` and named in
//! `crates/tool/src/safety/policy.rs`; a tool that is registered but not named
//! there will be refused by the fallback policy, which is the safe failure.

use std::error::Error;
use std::sync::Arc;

use agent_evolution_llm::ToolSpec;
use agent_evolution_tool::{decode_args, Call, Registry, Result as ToolResult, Tool};
use serde::Deserialize;
use serde_json::json;

struct Echo;

#[derive(Deserialize)]
struct Args {
    text: String,
}

impl Tool for Echo {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "echo".to_string(),
            description: "Return the text it was given.".to_string(),
            schema: json!({
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "Text to echo."}
                },
                "required": ["text"],
                "additionalProperties": false
            }),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: Args = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        ToolResult::ok(args.text)
    }
}

fn main() -> std::result::Result<(), Box<dyn Error>> {
    let registry = Registry::new([Arc::new(Echo) as Arc<dyn Tool>]);
    let tool = registry
        .lookup("echo")
        .ok_or("the registry lost its own tool")?;
    let result = tool.call(Call::new(
        "call-1",
        "echo",
        json!({"text": "hello from a tool"}),
        ".",
    ));
    if result.is_error {
        return Err(format!("echo failed: {} ({})", result.output, result.code).into());
    }
    println!("{}", result.output);
    println!("registered: {}", registry.names().join(", "));
    Ok(())
}
