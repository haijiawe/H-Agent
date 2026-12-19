//! Prompt half of root-only PTC mode.
//!
//! The model sees one tool, `run_script`, so the prompt has to carry the SDK
//! half: how scripts call tools and a compact signature per available tool.
//! Full JSON schemas stay behind `help(name)` inside the script — the prompt
//! lists one line per tool, not the whole catalog's parameters and prose.

use h_agent_llm::ToolSpec;

/// Build the root-mode section inserted after the workbench prompt.
///
/// `tools` is the registry view the script can reach. `run_script` itself is
/// omitted because a script cannot recurse into it.
pub fn root_prompt(tools: &[ToolSpec]) -> String {
    let mut out = String::from(
        "## PTC 根模式（覆盖前面的工具使用说明）\n\n\
         当前 `tools` 数组只暴露 `run_script`。其他工具没有消失：它们只能在 `run_script` 的脚本里通过 `tools.<name>(args)` 调用；直接调用 `tool_search`、`batch` 或其他工具会被拒绝。前面或后面的工作台、进度与记忆说明里提到的工具（如 `fs_read`、`progress`、`memory`），在本模式下也都改为在脚本内调用 `tools.<name>(args)`。\n\n\
         写法：\n\n\
         - 提交一段 JavaScript，最后一个表达式的值就是工具结果（对象自动序列化为 JSON）。只返回结论和必要数据；结果超过 64 KiB 会被截断。\n\
         - `tools.<name>(args)` 返回 `{ok, output, code, meta?}`。调用失败默认返回 `ok:false`，把调用参数设为 `throwOnError:true` 时改为抛异常。\n\
         - 参数不确定时，在同一脚本里调用 `help(\"工具名\")` 取该工具的完整参数 schema，`help()` 列出可用工具名。\n\
         - `phase(name, detail)` 与 `log(message, level)` 用来暴露进度；`remaining()` 返回剩余时间与调用次数。\n\
         - 多步任务写进一段脚本，循环、过滤、聚合都在脚本内完成；脚本内工具调用是同步的。\n\
         - 长任务用 `{runInBackground: true}` 启动，立即返回 `jobId`；之后用 `{job: id}` 查结果、`{cancel: id}` 停止、`{list: true}` 列出。脚本内不能递归调用 `run_script`。\n\
         - 每次内层调用都照常经过策略、审批、输出预算和事件日志；被拒绝时如实处理，不要绕过。\n\
         - 若会话开启了 `ptc.agents`，脚本里可用 `agent({prompt, name?, tools?, persona?, isolate?})` 启动一个子代理，`agents([...])` 最多 4 个并发；未开启时调用会被明确拒绝。\n\n",
    );

    let mut rows: Vec<&ToolSpec> = tools
        .iter()
        .filter(|spec| spec.name != "run_script")
        .collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    if rows.is_empty() {
        out.push_str("当前没有可用的内部工具；`run_script` 只能运行纯 JavaScript。\n");
        return out;
    }
    out.push_str(
        "可用工具（脚本里写 `tools.<name>(args)`；这里只列签名和一句话，完整 schema 用 `help(\"<name>\")` 按需查）：\n\n",
    );
    for spec in rows {
        out.push_str(&format!(
            "- `{}` — {}\n",
            signature(spec),
            summary(&spec.description, 140)
        ));
    }
    out
}

/// `name(required: type, optional?: type)` from a tool's own schema. The host
/// still validates arguments; this is the compact contract the model reads.
fn signature(spec: &ToolSpec) -> String {
    let Some(properties) = spec.schema.get("properties").and_then(|v| v.as_object()) else {
        return format!("{}(...)", spec.name);
    };
    if properties.is_empty() {
        return format!("{}()", spec.name);
    }
    let required: Vec<&str> = spec
        .schema
        .get("required")
        .and_then(|v| v.as_array())
        .map(|items| items.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let mut parts = Vec::with_capacity(properties.len());
    for (name, prop) in properties
        .iter()
        .filter(|(name, _)| required.contains(&name.as_str()))
    {
        parts.push(format!("{name}: {}", kind(prop)));
    }
    for (name, prop) in properties
        .iter()
        .filter(|(name, _)| !required.contains(&name.as_str()))
    {
        parts.push(format!("{name}?: {}", kind(prop)));
    }
    format!("{}({})", spec.name, parts.join(", "))
}

fn kind(prop: &serde_json::Value) -> String {
    match prop.get("type") {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(serde_json::Value::Array(items)) => {
            let names: Vec<&str> = items.iter().filter_map(|v| v.as_str()).collect();
            if names.is_empty() {
                "any".to_string()
            } else {
                names.join("|")
            }
        }
        _ => "any".to_string(),
    }
}

fn summary(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = flat.chars();
    let clipped: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{clipped}…")
    } else {
        clipped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(name: &str, schema: serde_json::Value, description: &str) -> ToolSpec {
        ToolSpec {
            name: name.to_string(),
            description: description.to_string(),
            schema,
        }
    }

    #[test]
    fn signatures_put_required_arguments_first_and_mark_optional_ones() {
        let read = spec(
            "fs_read",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "offset": {"type": "integer"},
                    "limit": {"type": "integer"}
                },
                "required": ["path"]
            }),
            "Read a file from the workspace.",
        );
        assert_eq!(
            signature(&read),
            "fs_read(path: string, limit?: integer, offset?: integer)"
        );
    }

    #[test]
    fn root_prompt_lists_one_line_per_tool_and_points_to_help() {
        let tools = vec![
            spec("run_script", json!({"type": "object"}), "script itself"),
            spec(
                "fs_read",
                json!({
                    "type": "object",
                    "properties": {"path": {"type": "string"}},
                    "required": ["path"]
                }),
                "Read a file from the workspace.\nIt is bounded.",
            ),
            spec(
                "shell",
                json!({
                    "type": "object",
                    "properties": {
                        "command": {"type": "string"},
                        "timeoutMs": {"type": ["integer", "null"]}
                    },
                    "required": ["command"]
                }),
                "Run a command.",
            ),
        ];
        let prompt = root_prompt(&tools);
        assert!(prompt.contains("只暴露 `run_script`"), "{prompt}");
        assert!(prompt.contains("`help(\"工具名\")`"), "{prompt}");
        assert!(
            prompt.contains(
                "- `fs_read(path: string)` — Read a file from the workspace. It is bounded."
            ),
            "{prompt}"
        );
        assert!(
            prompt
                .contains("- `shell(command: string, timeoutMs?: integer|null)` — Run a command."),
            "{prompt}"
        );
        assert!(
            !prompt
                .lines()
                .any(|line| line.starts_with("- `run_script(")),
            "run_script must not appear in its own SDK list: {prompt}"
        );
    }
}
