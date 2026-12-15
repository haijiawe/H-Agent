//! 批量调用：模型在一次工具调用里提交多条子调用，执行器逐条跑完再把带标签的
//! 结果一起还给它。
//!
//! 这是 PTC / `run_code` 的 Rust 原生子集：省掉的是 N 次模型往返，不是权限。
//! 每条子调用仍然各自走策略、审批、截断与 spill——`batch` 本身不碰磁盘，也没有
//! 自己的权限，所以它被拦下的正确位置永远是「某一条子调用被拒」，而不是一个
//! 名叫 batch 的开关。
//!
//! 为什么不做成注册表里的工具：注册表里的工具拿不到执行器（审批与策略都在执行器
//! 上），要拿就会形成 `Registry -> Tool -> Registry` 的环。让执行器自己展开它，
//! 环不存在，而「子调用必须走同一条门」这件事是结构上成立的，不靠调用者自觉。

use haijiawe_llm::ToolSpec;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::contract::{Call, Result, ERR_BAD_ARGS};

/// 工具名。执行器在查表之前就认出它。
pub const BATCH_TOOL: &str = "batch";

/// 一次最多几条子调用。
///
/// 20 是「一个模型真的会一口气问完的事」的上限，不是吞吐上限：再多的调用应该拆成
/// 多步，因为一步里任何一条失败，模型都要重新决定剩下的事，而它看得见的只有这一步
/// 的结果。
pub const BATCH_MAX_CALLS: usize = 20;

/// 接线时用的默认上限；0 表示这个执行器没有 batch 工具。
pub const DEFAULT_BATCH_MAX: usize = BATCH_MAX_CALLS;

/// 子调用里又写了 batch：拒绝，不递归。
///
/// 递归会带来深度、超时与错误归属三个问题，而它省下的往返可以用两条平级的
/// 调用换到，不值得。
pub const CODE_BATCH_NESTED: &str = "batch_nested";

/// 一条子调用。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchCall {
    pub tool: String,
    #[serde(default)]
    pub args: Value,
}

/// 给模型看的工具说明。
pub fn spec() -> ToolSpec {
    ToolSpec {
        name: BATCH_TOOL.to_string(),
        description: concat!(
            "Run several tool calls in one step. Use it when you already know the next ",
            "three or four calls and none of them depends on another one's output; it ",
            "saves a round trip, it does not grant anything. Each nested call still ",
            "goes through the same policy and the same approval, one after another, and ",
            "one failing call does not cancel the others. Nested batch calls are refused."
        )
        .to_string(),
        schema: json!({
            "type": "object",
            "properties": {
                "calls": {
                    "type": "array",
                    "maxItems": BATCH_MAX_CALLS,
                    "items": {
                        "type": "object",
                        "properties": {
                            "tool": {"type": "string"},
                            "args": {"type": "object"}
                        },
                        "required": ["tool"]
                    }
                }
            },
            "required": ["calls"]
        }),
    }
}

/// 解析并校验模型交来的参数。
///
/// 返回的错误是给模型看的原话：它只能对具体原因采取行动，「参数不合法」不行。
pub fn parse(args: &Value) -> std::result::Result<Vec<BatchCall>, String> {
    let list = args
        .get("calls")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            format!(
                "{BATCH_TOOL}: expected an object with a calls array, e.g. {{\"calls\":[{{\"tool\":\"fs_read\",\"args\":{{\"path\":\"src/main.rs\"}}}}]}}"
            )
        })?;
    if list.is_empty() {
        return Err(format!(
            "{BATCH_TOOL}: calls is empty; put the calls you were going to make into it, or call them one at a time"
        ));
    }
    if list.len() > BATCH_MAX_CALLS {
        return Err(format!(
            "{BATCH_TOOL}: {} calls is more than the limit of {BATCH_MAX_CALLS}; split the work into steps",
            list.len()
        ));
    }
    let mut out = Vec::with_capacity(list.len());
    for (index, item) in list.iter().enumerate() {
        let call: BatchCall = serde_json::from_value(item.clone())
            .map_err(|e| format!("{BATCH_TOOL}: calls[{index}] is not a call: {e}"))?;
        if call.tool.trim().is_empty() {
            return Err(format!("{BATCH_TOOL}: calls[{index}].tool is empty"));
        }
        if call.tool == BATCH_TOOL {
            return Err(format!(
                "{BATCH_TOOL}: calls[{index}] is another batch call; nesting is refused, put those calls here instead"
            ));
        }
        out.push(call);
    }
    Ok(out)
}

/// 把一组结果画成一段文本。
///
/// 每条都写清序号、工具名与 ok/code，因为模型下一步要引用的是「第 2 条那个读」，
/// 而不是它自己记得的顺序。输出原文不二次加工：截断与 spill 已经在子调用里做过了。
pub fn render(rows: &[(BatchCall, Result)]) -> String {
    let mut out = String::new();
    for (index, (call, result)) in rows.iter().enumerate() {
        if index > 0 {
            out.push_str("\n\n");
        }
        out.push_str(&format!(
            "--- calls[{index}]: {} (ok={}{})\n{}",
            call.tool,
            !result.is_error,
            if result.code.is_empty() {
                String::new()
            } else {
                format!(", code={}", result.code)
            },
            result.output
        ));
    }
    out
}

/// 执行器在展开 batch 时用来占位的空结果，测试也用它。
pub fn bad_args(message: String) -> Result {
    Result {
        output: message,
        is_error: true,
        code: ERR_BAD_ARGS.to_string(),
        ..Default::default()
    }
}

/// 子调用需要一个自己的 call id：日志只记父调用，但工具里的报错要能指名道姓。
pub fn nested_id(parent: &Call, index: usize) -> String {
    format!("{}.{index}", parent.id)
}
