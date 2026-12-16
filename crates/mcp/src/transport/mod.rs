//! Wire transports: JSON-RPC framing, stdio, and Streamable HTTP.

pub(crate) mod http;
pub(crate) mod jsonrpc;
pub(crate) mod sse;
pub(crate) mod stdio;

/// A change notification is a signal, not a document: an oversized parameter
/// body is replaced so a chatty server cannot make the bounded queue grow.
pub(crate) const MAX_NOTIFICATION_PARAMS_BYTES: usize = 64 << 10;

/// Keep one notification bounded. The method still names what changed; only an
/// oversized parameter body is replaced, so it cannot crowd out the next 127
/// signals.
pub(crate) fn compact_params(params: serde_json::Value) -> serde_json::Value {
    let bytes = serde_json::to_vec(&params)
        .map(|body| body.len())
        .unwrap_or(0);
    if bytes <= MAX_NOTIFICATION_PARAMS_BYTES {
        return params;
    }
    serde_json::json!({
        "truncated": true,
        "bytes": bytes,
        "note": format!("notification params exceeded {MAX_NOTIFICATION_PARAMS_BYTES} bytes"),
    })
}
