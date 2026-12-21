"""H-Agent plugin SDK for Python (protocol v1, standard library only).

The host speaks newline-delimited JSON-RPC 2.0 over stdin/stdout. Implement a
tool function and hand the tool table to ``serve_plugin``:

    from sdk import serve_plugin

    TOOLS = [{"name": "hello", "description": "...", "schema": {...}}]

    def call_tool(name, arguments):
        if name == "hello":
            return {"output": "hello, " + arguments["name"], "isError": False}
        return None  # unknown tool -> JSON-RPC -32602

    if __name__ == "__main__":
        serve_plugin("hello", "0.1.0", TOOLS, call_tool)

Rules that still apply to plugin code:

1. stdout is the protocol. Never ``print()``; write diagnostics to stderr.
2. Return ``isError: True`` for a tool that ran and failed. An exception raised
   by ``call_tool`` is converted to that same result shape and logged to stderr.
3. ``None`` from ``call_tool`` means "no such tool" (a caller bug), not a tool
   failure.
"""

import json
import sys
import traceback

PROTOCOL_VERSION = 1

INVALID_PARAMS = -32602
METHOD_NOT_FOUND = -32601
PARSE_ERROR = -32700
INTERNAL_ERROR = -32603
REFUSED = -32000


def _write(message):
    sys.stdout.write(json.dumps(message, separators=(",", ":")) + "\n")
    sys.stdout.flush()


def _reply(id_, result):
    _write({"jsonrpc": "2.0", "id": id_, "result": result})


def _fail(id_, code, message):
    _write({"jsonrpc": "2.0", "id": id_, "error": {"code": code, "message": message}})


def _tool_result(value):
    if value is None:
        return {"output": "", "isError": False}
    if isinstance(value, str):
        return {"output": value, "isError": False}
    if isinstance(value, dict) and isinstance(value.get("output"), str):
        return {
            "output": value["output"],
            "isError": bool(value.get("isError") or value.get("is_error")),
        }
    return {"output": json.dumps(value, ensure_ascii=False), "isError": False}


def serve_plugin(name, version, tools, call_tool):
    """Run a tools-only H-Agent plugin on stdin/stdout."""
    public_tools = []
    for tool in tools:
        if not isinstance(tool, dict) or not isinstance(tool.get("name"), str):
            raise ValueError("every tool needs a non-empty name")
        public_tools.append(
            {
                "name": tool["name"],
                "description": tool.get("description", ""),
                "schema": tool.get("schema", {"type": "object", "properties": {}}),
            }
        )
    known = {tool["name"] for tool in public_tools}

    def handle(message):
        has_id = "id" in message and message["id"] is not None
        id_ = message.get("id")
        method = message.get("method")

        if method == "initialize":
            params = message.get("params")
            if not isinstance(params, dict) or params.get("protocolVersion") != PROTOCOL_VERSION:
                _fail(id_, REFUSED, "this plugin speaks protocol version %d" % PROTOCOL_VERSION)
                return False
            _reply(
                id_,
                {
                    "protocolVersion": PROTOCOL_VERSION,
                    "name": name,
                    "version": version,
                    "capabilities": {
                        "tools": bool(public_tools),
                        "prompts": False,
                        "hooks": [],
                    },
                },
            )
            return False

        if method == "tools/list":
            _reply(id_, {"tools": public_tools})
            return False

        if method == "tools/call":
            params = message.get("params") if isinstance(message.get("params"), dict) else {}
            tool_name = params.get("name")
            if not isinstance(tool_name, str) or tool_name == "":
                _fail(id_, INVALID_PARAMS, "tools/call needs a tool name")
                return False
            if tool_name not in known:
                _fail(id_, INVALID_PARAMS, "no tool named %s" % json.dumps(tool_name))
                return False
            arguments = params.get("arguments")
            if not isinstance(arguments, dict):
                arguments = {}
            try:
                result = _tool_result(call_tool(tool_name, arguments))
            except Exception as error:  # noqa: BLE001 - converted into a tool result
                sys.stderr.write("%s: tool %s failed: %s\n" % (name, tool_name, error))
                traceback.print_exc(file=sys.stderr)
                result = {
                    "output": "tool %s failed: %s" % (tool_name, error),
                    "isError": True,
                }
            _reply(id_, result)
            return False

        if method == "initialized":
            return False

        if method == "shutdown":
            _reply(id_, {})
            return True

        if has_id:
            _fail(id_, METHOD_NOT_FOUND, "no method named %s" % json.dumps(method))
        return False

    for raw_line in sys.stdin:
        line = raw_line.strip()
        if not line:
            continue
        try:
            message = json.loads(line)
        except ValueError as error:
            _fail(None, PARSE_ERROR, "the line is not JSON: %s" % error)
            continue
        if not isinstance(message, dict):
            _fail(None, INVALID_PARAMS, "request must be a JSON object")
            continue
        try:
            if handle(message):
                break
        except Exception as error:  # noqa: BLE001 - answer instead of hanging the caller
            sys.stderr.write("%s: handler threw: %s\n" % (name, error))
            traceback.print_exc(file=sys.stderr)
            if "id" in message:
                _fail(message.get("id"), INTERNAL_ERROR, "the plugin failed inside %s" % message.get("method"))