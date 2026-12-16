//! Line-delimited JSON-RPC 2.0 MCP server exposing the plugin toolkit tools.

use std::io::{self, BufRead, BufWriter, Write};
use std::path::Path;

use serde_json::{Value, json};

use crate::{capabilities, check, pack, scaffold, sim};

const PROTOCOL_VERSION: &str = "2024-11-05";

enum ToolError {
    InvalidParams(String),
    Execution(String),
}

pub fn serve_stdio() -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    for line in stdin.lock().lines() {
        let line = line.map_err(|err| format!("failed to read stdin: {err}"))?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(response) = handle_line(&line) {
            writeln!(writer, "{response}")
                .map_err(|err| format!("failed to write stdout: {err}"))?;
            writer
                .flush()
                .map_err(|err| format!("failed to flush stdout: {err}"))?;
        }
    }
    Ok(())
}

pub fn handle_line(line: &str) -> Option<Value> {
    let request: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(err) => {
            return Some(error_response(
                Value::Null,
                -32700,
                &format!("Parse error: {err}"),
            ));
        }
    };
    handle_request(&request)
}

fn handle_request(request: &Value) -> Option<Value> {
    let id = request.get("id").cloned();
    let Some(method) = request.get("method").and_then(Value::as_str) else {
        return Some(error_response(
            id.unwrap_or(Value::Null),
            -32600,
            "Invalid Request: missing method",
        ));
    };
    let id = id?;
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    match method {
        "initialize" => Some(ok_response(id, initialize_result())),
        "notifications/initialized" | "notifications/cancelled" => Some(ok_response(id, json!({}))),
        "ping" => Some(ok_response(id, json!({}))),
        "tools/list" => Some(ok_response(id, json!({"tools": tool_definitions()}))),
        "tools/call" => Some(handle_tools_call(id, &params)),
        _ => Some(error_response(
            id,
            -32601,
            &format!("Method not found: {method}"),
        )),
    }
}

fn initialize_result() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": {
            "tools": {}
        },
        "serverInfo": {
            "name": "sunrise-plugin",
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}

fn tool_definitions() -> Value {
    let capability_ids = capabilities::host_ids();
    json!([
        {
            "name": "scaffold_plugin",
            "description": "Create a standalone Sunrise SDK 8.1.2 plugin crate with selected host capability owner tokens wired into the lifecycle hooks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Plugin/crate name using ASCII letters, digits, '-' or '_' (for example my-plugin)."
                    },
                    "out": {
                        "type": "string",
                        "description": "Exact output directory for the crate (defaults to ./<name>). Must be absent or empty."
                    },
                    "capabilities": {
                        "type": "array",
                        "items": {
                            "type": "string",
                            "enum": capability_ids
                        },
                        "description": "Optional host capability ids to wire into PluginContext owner minting and on_disable teardown (recipes are lookup-only)."
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }
        },
        {
            "name": "lookup_capability",
            "description": "Return exact SDK 8.1.2 host trait, ServerContext accessor, PluginContext owner method, cleanup contract, and a 15-line snippet for one host capability or production recipe, or list all 11 capabilities and 3 recipes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "capability": {
                        "type": "string",
                        "description": "Capability or recipe id such as batch, display, effect, or multitick_scheduler; use \"list\" or omit to list all."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "check_plugin",
            "description": "Statically inspect a plugin's src/ for ApiVersion::new(8, 0), on_disable, absence of unsafe, Folia repeating-task cleanup, Cargo.toml cdylib crate-type, and sunrise-mod.toml validity; optionally run cargo test and clippy -D warnings.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the plugin crate root (or its src directory)."
                    },
                    "run_cargo": {
                        "type": "boolean",
                        "description": "Run cargo test and cargo clippy --all-targets -- -D warnings in the plugin directory.",
                        "default": false
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            }
        },
        {
            "name": "pack_smod",
            "description": "Validate sunrise-mod.toml, run cargo build --lib, locate the compiled cdylib, and write a .smod zip containing the manifest, Cargo files, src/**, and cdylib.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "plugin_dir": {
                        "type": "string",
                        "description": "Path to the plugin crate directory."
                    },
                    "out": {
                        "type": "string",
                        "description": "Output path for the .smod archive (for example my-plugin.smod)."
                    }
                },
                "required": ["plugin_dir", "out"],
                "additionalProperties": false
            }
        },
        {
            "name": "sim_plugin",
            "description": "Boot a plugin in a temporary in-process harness, run scripted join/command/place/break/tick/assert_msg/quit actions, disable it cleanly, and return a JSON summary.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the plugin crate directory."
                    },
                    "plugin_type": {
                        "type": "string",
                        "description": "Plugin struct name (for example FooPlugin); auto-detected from src/lib.rs when omitted."
                    },
                    "actions": {
                        "type": "string",
                        "description": "Semicolon-separated action script using join <player>, cmd <player> <command>, tick <count>, place <player> <x> <y> <z> <material> [world], break <player> <x> <y> <z> [world], assert_msg <substring>, quit <player> (default: \"join TestPlayer; tick 5; quit TestPlayer\")."
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            }
        }
    ])
}

fn handle_tools_call(id: Value, params: &Value) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return error_response(id, -32602, "Invalid params: missing tool name");
    };
    let arguments = match params.get("arguments") {
        None => json!({}),
        Some(value) if value.is_object() => value.clone(),
        Some(_) => {
            return error_response(
                id,
                -32602,
                "Invalid params: `arguments` must be a JSON object",
            );
        }
    };
    match call_tool(name, &arguments) {
        Ok(value) => ok_response(id, tool_success(value)),
        Err(ToolError::InvalidParams(message)) => error_response(id, -32602, &message),
        Err(ToolError::Execution(message)) => ok_response(id, tool_error(&message)),
    }
}

fn reject_unknown_args(tool: &str, args: &Value, allowed: &[&str]) -> Result<(), ToolError> {
    if let Some(object) = args.as_object() {
        for key in object.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(ToolError::InvalidParams(format!(
                    "Invalid params: unknown argument `{key}` for tool `{tool}`"
                )));
            }
        }
    }
    Ok(())
}

fn call_tool(name: &str, args: &Value) -> Result<Value, ToolError> {
    match name {
        "scaffold_plugin" => {
            reject_unknown_args(name, args, &["name", "out", "capabilities"])?;
            let plugin_name = require_str(args, "name")?;
            let out = optional_str(args, "out")?;
            let selected = parse_capabilities_arg(args)?;
            let result = scaffold::scaffold_plugin(plugin_name, out.map(Path::new), &selected)
                .map_err(ToolError::Execution)?;
            serde_json::to_value(result).map_err(|err| ToolError::Execution(err.to_string()))
        }
        "lookup_capability" => {
            reject_unknown_args(name, args, &["capability"])?;
            let requested = optional_str(args, "capability")?.unwrap_or("list");
            if requested == "list" {
                let summaries: Vec<Value> = capabilities::all()
                    .iter()
                    .map(|capability| {
                        json!({
                            "id": capability.id,
                            "title": capability.title,
                            "description": capability.description,
                            "api_stability": capability.api_stability,
                            "host_trait": capability.host_trait,
                            "server_accessor": capability.server_accessor,
                            "owner_method": capability.owner_method
                        })
                    })
                    .collect();
                Ok(json!({ "capabilities": summaries }))
            } else if let Some(capability) = capabilities::find(requested) {
                serde_json::to_value(capability)
                    .map_err(|err| ToolError::Execution(err.to_string()))
            } else {
                Err(ToolError::InvalidParams(format!(
                    "unknown capability '{requested}'; valid capabilities: {}",
                    capabilities::ids().join(", ")
                )))
            }
        }
        "check_plugin" => {
            reject_unknown_args(name, args, &["path", "run_cargo"])?;
            let path = require_str(args, "path")?;
            let run_cargo = optional_bool(args, "run_cargo")?.unwrap_or(false);
            let report =
                check::check_plugin(Path::new(path), run_cargo).map_err(ToolError::Execution)?;
            serde_json::to_value(report).map_err(|err| ToolError::Execution(err.to_string()))
        }
        "pack_smod" => {
            reject_unknown_args(name, args, &["plugin_dir", "out"])?;
            let plugin_dir = require_str(args, "plugin_dir")?;
            let out = require_str(args, "out")?;
            let result = pack::pack_plugin(Path::new(plugin_dir), Path::new(out))
                .map_err(ToolError::Execution)?;
            serde_json::to_value(result).map_err(|err| ToolError::Execution(err.to_string()))
        }
        "sim_plugin" => {
            reject_unknown_args(name, args, &["path", "plugin_type", "actions"])?;
            let path = require_str(args, "path")?;
            let plugin_type = optional_str(args, "plugin_type")?;
            let actions = optional_str(args, "actions")?;
            let result = sim::sim_plugin(Path::new(path), plugin_type, actions)
                .map_err(ToolError::Execution)?;
            serde_json::to_value(result).map_err(|err| ToolError::Execution(err.to_string()))
        }
        _ => Err(ToolError::InvalidParams(format!("unknown tool '{name}'"))),
    }
}

fn require_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    let value = optional_str(args, key)?
        .ok_or_else(|| ToolError::InvalidParams(format!("missing required argument `{key}`")))?;
    if value.trim().is_empty() {
        return Err(ToolError::InvalidParams(format!(
            "argument `{key}` must not be empty"
        )));
    }
    Ok(value)
}

fn optional_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.as_str())),
        Some(_) => Err(ToolError::InvalidParams(format!(
            "argument `{key}` must be a string"
        ))),
    }
}

fn optional_bool(args: &Value, key: &str) -> Result<Option<bool>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(ToolError::InvalidParams(format!(
            "argument `{key}` must be a boolean"
        ))),
    }
}

fn parse_capabilities_arg(args: &Value) -> Result<Vec<String>, ToolError> {
    match args.get("capabilities") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut selected = Vec::with_capacity(items.len());
            for item in items {
                let Some(value) = item.as_str() else {
                    return Err(ToolError::InvalidParams(
                        "argument `capabilities` must contain only strings".to_owned(),
                    ));
                };
                if !capabilities::host_ids().contains(&value) {
                    return Err(ToolError::InvalidParams(format!(
                        "unknown or non-scaffoldable capability '{value}'; valid capabilities: {}",
                        capabilities::host_ids().join(", ")
                    )));
                }
                selected.push(value.to_owned());
            }
            Ok(selected)
        }
        Some(Value::String(raw)) => capabilities::parse_csv(raw).map_err(ToolError::InvalidParams),
        Some(_) => Err(ToolError::InvalidParams(
            "argument `capabilities` must be an array of strings or a CSV string".to_owned(),
        )),
    }
}

fn ok_response(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn error_response(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

fn tool_success(value: Value) -> Value {
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
    json!({
        "content": [
            {
                "type": "text",
                "text": text
            }
        ],
        "isError": false
    })
}

fn tool_error(message: &str) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": message
            }
        ],
        "isError": true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(value: Value) -> Option<Value> {
        handle_line(&value.to_string())
    }

    #[test]
    fn initialize_returns_protocol_and_server_info() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1.0.0"}
            }
        }))
        .unwrap_or_else(|| panic!("initialize must respond"));
        assert_eq!(response["jsonrpc"], "2.0");
        assert_eq!(response["id"], 1);
        assert_eq!(response["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(response["result"]["serverInfo"]["name"], "sunrise-plugin");
        assert!(response["result"]["capabilities"]["tools"].is_object());
    }

    #[test]
    fn initialized_notification_produces_no_response() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }));
        assert!(response.is_none());
    }

    #[test]
    fn tools_list_exposes_all_five_tools_with_object_schemas() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": "list-1",
            "method": "tools/list"
        }))
        .unwrap_or_else(|| panic!("tools/list must respond"));
        assert_eq!(response["id"], "list-1");
        let tools = response["result"]["tools"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(tools.len(), 5);
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        for expected in [
            "scaffold_plugin",
            "lookup_capability",
            "check_plugin",
            "pack_smod",
            "sim_plugin",
        ] {
            assert!(names.contains(&expected), "missing tool {expected}");
        }
        for tool in &tools {
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert!(tool["description"].as_str().is_some());
        }
        let sim_tool = tools
            .iter()
            .find(|tool| tool["name"] == "sim_plugin")
            .cloned()
            .unwrap_or_else(|| panic!("sim_plugin tool must exist"));
        let properties = &sim_tool["inputSchema"]["properties"];
        assert!(properties["path"].is_object());
        assert!(properties["plugin_type"].is_object());
        assert!(properties["actions"].is_object());
        assert_eq!(sim_tool["inputSchema"]["required"], json!(["path"]));
    }

    #[test]
    fn tools_call_sim_plugin_validates_and_reports_execution_errors() {
        let missing_path = request(json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "sim_plugin",
                "arguments": {}
            }
        }))
        .unwrap_or_else(|| panic!("invalid params response"));
        assert_eq!(missing_path["error"]["code"], -32602);

        let bad_type = request(json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "sim_plugin",
                "arguments": {"path": "/definitely/missing", "plugin_type": 42}
            }
        }))
        .unwrap_or_else(|| panic!("invalid params response"));
        assert_eq!(bad_type["error"]["code"], -32602);

        let execution = request(json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "sim_plugin",
                "arguments": {"path": "/definitely/missing"}
            }
        }))
        .unwrap_or_else(|| panic!("execution error response"));
        assert_eq!(execution["result"]["isError"], true);
        let text = execution["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains("does not exist"), "unexpected error: {text}");
    }

    #[test]
    fn tools_call_lookup_capability_returns_exact_contract() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "lookup_capability",
                "arguments": {"capability": "batch"}
            }
        }))
        .unwrap_or_else(|| panic!("tools/call must respond"));
        assert_eq!(response["id"], 7);
        assert_eq!(response["result"]["isError"], false);
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        let capability: Value =
            serde_json::from_str(text).unwrap_or_else(|err| panic!("invalid tool text: {err}"));
        assert_eq!(capability["id"], "batch");
        assert_eq!(capability["host_trait"], "BatchHost");
        assert_eq!(capability["server_accessor"], "batch_host()");
        assert_eq!(capability["owner_method"], "batch_owner()");
        assert_eq!(
            capability["snippet"]
                .as_str()
                .unwrap_or_default()
                .lines()
                .count(),
            15
        );
    }

    #[test]
    fn tools_call_lookup_capability_lists_all_capabilities() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "lookup_capability",
                "arguments": {}
            }
        }))
        .unwrap_or_else(|| panic!("tools/call must respond"));
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        let value: Value =
            serde_json::from_str(text).unwrap_or_else(|err| panic!("invalid tool text: {err}"));
        let listed = value["capabilities"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(listed.len(), 14);
    }

    #[test]
    fn invalid_json_and_unknown_methods_return_jsonrpc_errors() {
        let parse_error =
            handle_line("{not json").unwrap_or_else(|| panic!("parse error response"));
        assert_eq!(parse_error["error"]["code"], -32700);
        assert!(parse_error["id"].is_null());

        let unknown = request(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "does/not/exist"
        }))
        .unwrap_or_else(|| panic!("unknown method response"));
        assert_eq!(unknown["error"]["code"], -32601);

        let bad_lookup = request(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "lookup_capability",
                "arguments": {"capability": "nope"}
            }
        }))
        .unwrap_or_else(|| panic!("invalid params response"));
        assert_eq!(bad_lookup["error"]["code"], -32602);
    }

    #[test]
    fn tools_call_rejects_non_object_arguments() {
        for bad in [json!([]), json!(42), json!("str"), json!(true), json!(null)] {
            let response = request(json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {
                    "name": "lookup_capability",
                    "arguments": bad
                }
            }))
            .unwrap_or_else(|| panic!("invalid params response"));
            assert_eq!(response["error"]["code"], -32602);
            assert_eq!(response["id"], 9);
        }
    }

    #[test]
    fn tools_call_rejects_unknown_argument_keys() {
        let cases = [
            ("scaffold_plugin", json!({"name": "demo", "extra": true})),
            (
                "lookup_capability",
                json!({"capability": "batch", "extra": true}),
            ),
            ("check_plugin", json!({"path": "/tmp/demo", "extra": true})),
            (
                "pack_smod",
                json!({"plugin_dir": "/tmp/demo", "out": "/tmp/demo.smod", "extra": true}),
            ),
            ("sim_plugin", json!({"path": "/tmp/demo", "extra": true})),
        ];
        for (tool, arguments) in cases {
            let response = request(json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tools/call",
                "params": {
                    "name": tool,
                    "arguments": arguments
                }
            }))
            .unwrap_or_else(|| panic!("unknown argument response for {tool}"));
            assert_eq!(response["error"]["code"], -32602, "tool {tool}: {response}");
            let message = response["error"]["message"].as_str().unwrap_or_default();
            assert!(
                message.contains("unknown argument `extra`"),
                "tool {tool}: {message}"
            );
        }
    }
}
