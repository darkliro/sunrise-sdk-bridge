//! Line-delimited JSON-RPC 2.0 MCP server exposing the plugin toolkit tools.

use std::io::{self, BufRead, BufWriter, Write};
use std::path::Path;

use serde_json::{Value, json};

use crate::{capabilities, check, pack, scaffold, sim};

const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 2] = ["2025-06-18", "2024-11-05"];
const SKILL_MD: &str = include_str!("../../../skills/sunrise-plugin/SKILL.md");
const LLMS_TXT: &str = include_str!("../../../llms.txt");

enum ToolError {
    InvalidParams(String),
    Execution(String),
    NotFound(String),
}

pub struct McpServer {
    negotiated_version: &'static str,
}

impl Default for McpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl McpServer {
    pub fn new() -> Self {
        Self {
            negotiated_version: DEFAULT_PROTOCOL_VERSION,
        }
    }

    pub fn handle_line(&mut self, line: &str) -> Option<Value> {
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
        self.handle_request(&request)
    }

    fn handle_request(&mut self, request: &Value) -> Option<Value> {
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
            "initialize" => {
                let requested = params.get("protocolVersion").and_then(Value::as_str);
                let version = negotiate_protocol_version(requested);
                self.negotiated_version = version;
                Some(ok_response(id, initialize_result(version)))
            }
            "notifications/initialized" | "notifications/cancelled" => {
                Some(ok_response(id, json!({})))
            }
            "ping" => Some(ok_response(id, json!({}))),
            "tools/list" => Some(ok_response(id, json!({"tools": tool_definitions()}))),
            "tools/call" => Some(self.handle_tools_call(id, &params)),
            "resources/list" => Some(ok_response(
                id,
                json!({"resources": resource_definitions()}),
            )),
            "resources/templates/list" => Some(ok_response(
                id,
                json!({"resourceTemplates": resource_template_definitions()}),
            )),
            "resources/read" => Some(handle_resources_read(id, &params)),
            "prompts/list" => Some(ok_response(id, json!({"prompts": prompt_definitions()}))),
            "prompts/get" => Some(handle_prompts_get(id, &params)),
            _ => Some(error_response(
                id,
                -32601,
                &format!("Method not found: {method}"),
            )),
        }
    }

    fn handle_tools_call(&self, id: Value, params: &Value) -> Value {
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
        let include_structured = self.negotiated_version == "2025-06-18";
        match call_tool(name, &arguments) {
            Ok(value) => ok_response(id, tool_success(value, include_structured)),
            Err(ToolError::InvalidParams(message)) => error_response(id, -32602, &message),
            Err(ToolError::Execution(message)) => {
                ok_response(id, tool_error(name, &message, include_structured))
            }
            Err(ToolError::NotFound(message)) => error_response(id, -32002, &message),
        }
    }
}

pub fn serve_stdio() -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    let mut server = McpServer::new();
    for line in stdin.lock().lines() {
        let line = line.map_err(|err| format!("failed to read stdin: {err}"))?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(response) = server.handle_line(&line) {
            writeln!(writer, "{response}")
                .map_err(|err| format!("failed to write stdout: {err}"))?;
            writer
                .flush()
                .map_err(|err| format!("failed to flush stdout: {err}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn handle_line(line: &str) -> Option<Value> {
    McpServer::new().handle_line(line)
}

fn negotiate_protocol_version(requested: Option<&str>) -> &'static str {
    requested
        .and_then(|version| {
            SUPPORTED_PROTOCOL_VERSIONS
                .into_iter()
                .find(|supported| *supported == version)
        })
        .unwrap_or(DEFAULT_PROTOCOL_VERSION)
}

fn initialize_result(negotiated_version: &'static str) -> Value {
    json!({
        "protocolVersion": negotiated_version,
        "capabilities": {
            "tools": {},
            "resources": {},
            "prompts": {}
        },
        "serverInfo": {
            "name": "sunrise-plugin",
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}

fn resource_definitions() -> Value {
    let mut resources = vec![
        json!({
            "uri": "sunrise://skill",
            "name": "sunrise-plugin-skill",
            "description": "Portable agent skill for building, checking, simulating, and packing Sunrise SDK 8.x plugins.",
            "mimeType": "text/markdown"
        }),
        json!({
            "uri": "sunrise://llms.txt",
            "name": "sunrise-llms-txt",
            "description": "Concise SDK 8.1.2 rules, capability table, production recipes, and workflow for coding agents.",
            "mimeType": "text/plain"
        }),
        json!({
            "uri": "sunrise://compat",
            "name": "sunrise-compat",
            "description": "JSON compatibility matrix for the 11 host capabilities and 3 production recipes.",
            "mimeType": "application/json"
        }),
    ];
    for capability in capabilities::all() {
        let id = capability.id;
        resources.push(json!({
            "uri": format!("sunrise://capability/{id}"),
            "name": format!("capability-{id}"),
            "description": capability.description,
            "mimeType": "application/json"
        }));
    }
    Value::Array(resources)
}

fn resource_template_definitions() -> Value {
    json!([
        {
            "uriTemplate": "sunrise://capability/{id}",
            "name": "sunrise-capability",
            "description": "JSON metadata, lifecycle contract, and snippet for one capability or recipe id.",
            "mimeType": "application/json"
        }
    ])
}

fn handle_resources_read(id: Value, params: &Value) -> Value {
    let Some(uri) = params.get("uri").and_then(Value::as_str) else {
        return error_response(id, -32602, "Invalid params: missing resource uri");
    };
    match read_resource(uri) {
        Ok((mime_type, text)) => ok_response(
            id,
            json!({
                "contents": [
                    {
                        "uri": uri,
                        "mimeType": mime_type,
                        "text": text
                    }
                ]
            }),
        ),
        Err(ToolError::InvalidParams(message)) => error_response(id, -32602, &message),
        Err(ToolError::Execution(message)) => error_response(id, -32603, &message),
        Err(ToolError::NotFound(message)) => error_response(id, -32002, &message),
    }
}

fn read_resource(uri: &str) -> Result<(&'static str, String), ToolError> {
    match uri {
        "sunrise://skill" => Ok(("text/markdown", SKILL_MD.to_owned())),
        "sunrise://llms.txt" => Ok(("text/plain", LLMS_TXT.to_owned())),
        "sunrise://compat" => {
            let text = serde_json::to_string_pretty(&capabilities::compat_matrix())
                .map_err(|err| ToolError::Execution(err.to_string()))?;
            Ok(("application/json", text))
        }
        _ => {
            let Some(capability_id) = uri.strip_prefix("sunrise://capability/") else {
                return Err(ToolError::NotFound(format!("Resource not found: '{uri}'")));
            };
            let Some(capability) = capabilities::find(capability_id) else {
                return Err(ToolError::NotFound(format!("Resource not found: '{uri}'")));
            };
            let text = serde_json::to_string_pretty(capability)
                .map_err(|err| ToolError::Execution(err.to_string()))?;
            Ok(("application/json", text))
        }
    }
}

fn prompt_definitions() -> Value {
    json!([
        {
            "name": "build-plugin",
            "description": "Step-by-step agent prompt for scaffolding, implementing, checking, simulating, verifying, and packing a Sunrise SDK 8.x plugin.",
            "arguments": [
                {
                    "name": "name",
                    "description": "Plugin/crate name (defaults to my-plugin).",
                    "required": false
                },
                {
                    "name": "capabilities",
                    "description": "Comma-separated capability ids to wire in (defaults to display,effect).",
                    "required": false
                }
            ]
        },
        {
            "name": "port-java-plugin",
            "description": "Guided five-step workflow for porting a Java plugin to a Sunrise Rust plugin: audit, scaffold, check, simulate, verify.",
            "arguments": [
                {
                    "name": "path",
                    "description": "Path to the Java plugin directory to audit (defaults to .).",
                    "required": false
                },
                {
                    "name": "name",
                    "description": "Target Rust plugin/crate name (defaults to my-plugin).",
                    "required": false
                }
            ]
        },
        {
            "name": "fix-diagnostics",
            "description": "Guided workflow for diagnosing and fixing check_plugin, sim_plugin, and verify_plugin failures.",
            "arguments": [
                {
                    "name": "path",
                    "description": "Path to the Sunrise plugin crate directory (defaults to .).",
                    "required": false
                }
            ]
        }
    ])
}

fn handle_prompts_get(id: Value, params: &Value) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return error_response(id, -32602, "Invalid params: missing prompt name");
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
    let (prompt, description) = match name {
        "build-plugin" => {
            let outcome = (|| -> Result<(String, String), ToolError> {
                reject_unknown_args("build-plugin", &arguments, &["name", "capabilities"])?;
                let plugin_name = prompt_arg(&arguments, "name", "my-plugin")?;
                let selected = prompt_arg(&arguments, "capabilities", "display,effect")?;
                let prompt = build_plugin_prompt(&plugin_name, &selected);
                Ok((
                    prompt,
                    format!("Step-by-step build plan for the {plugin_name} Sunrise plugin."),
                ))
            })();
            match outcome {
                Ok(result) => result,
                Err(ToolError::InvalidParams(message)) => {
                    return error_response(id, -32602, &message);
                }
                Err(ToolError::Execution(message)) => {
                    return error_response(id, -32603, &message);
                }
                Err(ToolError::NotFound(message)) => {
                    return error_response(id, -32002, &message);
                }
            }
        }
        "port-java-plugin" => {
            let outcome = (|| -> Result<(String, String), ToolError> {
                reject_unknown_args("port-java-plugin", &arguments, &["path", "name"])?;
                let java_path = prompt_arg(&arguments, "path", ".")?;
                let plugin_name = prompt_arg(&arguments, "name", "my-plugin")?;
                let prompt = port_java_plugin_prompt(&java_path, &plugin_name);
                Ok((
                    prompt,
                    format!("Guided Java-to-Sunrise porting workflow for {java_path}."),
                ))
            })();
            match outcome {
                Ok(result) => result,
                Err(ToolError::InvalidParams(message)) => {
                    return error_response(id, -32602, &message);
                }
                Err(ToolError::Execution(message)) => {
                    return error_response(id, -32603, &message);
                }
                Err(ToolError::NotFound(message)) => {
                    return error_response(id, -32002, &message);
                }
            }
        }
        "fix-diagnostics" => {
            let outcome = (|| -> Result<(String, String), ToolError> {
                reject_unknown_args("fix-diagnostics", &arguments, &["path"])?;
                let plugin_path = prompt_arg(&arguments, "path", ".")?;
                let prompt = fix_diagnostics_prompt(&plugin_path);
                Ok((
                    prompt,
                    format!("Guided diagnostics workflow for {plugin_path}."),
                ))
            })();
            match outcome {
                Ok(result) => result,
                Err(ToolError::InvalidParams(message)) => {
                    return error_response(id, -32602, &message);
                }
                Err(ToolError::Execution(message)) => {
                    return error_response(id, -32603, &message);
                }
                Err(ToolError::NotFound(message)) => {
                    return error_response(id, -32002, &message);
                }
            }
        }
        _ => return error_response(id, -32602, &format!("unknown prompt '{name}'")),
    };
    ok_response(
        id,
        json!({
            "description": description,
            "messages": [
                {
                    "role": "user",
                    "content": {
                        "type": "text",
                        "text": prompt
                    }
                }
            ]
        }),
    )
}

fn prompt_arg(arguments: &Value, key: &str, default: &str) -> Result<String, ToolError> {
    match optional_str(arguments, key)? {
        Some(value) if !value.trim().is_empty() => Ok(value.trim().to_owned()),
        _ => Ok(default.to_owned()),
    }
}

fn build_plugin_prompt(plugin_name: &str, selected: &str) -> String {
    format!(
        "Build the Sunrise SDK 8.1.2 plugin `{plugin_name}` with capabilities `{selected}`.\n\
1. Read the MCP resources `sunrise://skill`, `sunrise://llms.txt`, and `sunrise://compat` to confirm SDK rules and bridge gaps.\n\
2. Call `lookup_capability` for each capability or recipe in `{selected}` to get its exact host trait, ServerContext accessor, owner method, cleanup contract, and snippet.\n\
3. Call `scaffold_plugin` with `name` = \"{plugin_name}\" and `capabilities` = \"{selected}\" (recipes are lookup-only; remove any recipe id before scaffolding).\n\
4. Implement the plugin hooks, owner minting, and `on_disable` cleanup using only the returned contracts; never use `unsafe` or invent non-SDK APIs.\n\
5. Call `check_plugin` on the plugin path and fix every diagnostic.\n\
6. Call `sim_plugin` with scripted actions to verify runtime behavior; call `doctor_plugin` if environment or toolchain checks fail.\n\
7. Call `verify_plugin` and then `pack_smod` to produce the final `.smod` artifact."
    )
}

fn port_java_plugin_prompt(java_path: &str, plugin_name: &str) -> String {
    format!(
        "Port the Java plugin at `{java_path}` to the Sunrise SDK 8.1.2 plugin `{plugin_name}`.\n\
1. Call `audit_java_plugin` with `path` = \"{java_path}\" to inspect commands, API usage, blockers, and the migration plan (or read `sunrise://compat` for live_host vs bridge stub status).\n\
2. Save the audit JSON and call `scaffold_plugin` with `name` = \"{plugin_name}\", `from_audit` = \"<audit.json>\", and an optional `variant` (minimal, standard, or storage) to generate the Rust crate and selected capabilities.\n\
3. Call `check_plugin` on the generated plugin path (use `run_cargo` = true when cargo is available) and fix every diagnostic.\n\
4. Implement the ported behavior and verify it with `sim_plugin` scripted actions (or a .sim.toml scenario); use `host` = \"bridge-strict\" to detect reliance on bridge-gap capabilities.\n\
5. Call `verify_plugin` on the ported crate and resolve every remaining issue before packing with `pack_smod`."
    )
}

fn fix_diagnostics_prompt(plugin_path: &str) -> String {
    format!(
        "Diagnose and fix the Sunrise SDK plugin at `{plugin_path}`.\n\
1. Call `check_plugin` on `{plugin_path}` and address every static diagnostic first (manifest, ApiVersion, cdylib crate-type, on_disable cleanup, unsafe usage).\n\
2. Re-run `check_plugin` with `run_cargo` = true if compiler or clippy diagnostics remain, and fix them against the exact SDK contracts from `lookup_capability` and `sunrise://capability/<id>`.\n\
3. Call `sim_plugin` (or with `host` = \"bridge-strict\") to reproduce runtime failures, adjust the implementation, and re-run until the summary has no errors.\n\
4. Call `doctor_plugin` with `path` = \"{plugin_path}\" when toolchain or environment checks are the blocker, and apply the reported remediation.\n\
5. Call `verify_plugin` on `{plugin_path}` to confirm the final report is clean before packing."
    )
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
                    },
                    "variant": {
                        "type": "string",
                        "enum": ["minimal", "standard", "storage"],
                        "description": "Scaffold template variant (defaults to standard)."
                    },
                    "from_audit": {
                        "type": "string",
                        "description": "Path to a Java audit JSON report; derives the plugin name, capabilities, and default variant from the audit."
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }
        },
        {
            "name": "lookup_capability",
            "description": "Return exact SDK 8.1.2 host trait, ServerContext accessor, PluginContext owner method, cleanup contract, and a 15-line snippet for one host capability or production recipe, list all 11 capabilities and 3 recipes, or search capabilities with a query.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "capability": {
                        "type": "string",
                        "description": "Capability or recipe id such as batch, display, effect, or multitick_scheduler; use \"list\" or omit to list all."
                    },
                    "search": {
                        "type": "string",
                        "description": "Case-insensitive search query matched against capability id, host trait, description, and accessor."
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
                    },
                    "release": {
                        "type": "boolean",
                        "description": "Build with cargo --release.",
                        "default": false
                    },
                    "locked": {
                        "type": "boolean",
                        "description": "Require an existing Cargo.lock and pass --locked to cargo build.",
                        "default": false
                    }
                },
                "required": ["plugin_dir", "out"],
                "additionalProperties": false
            }
        },
        {
            "name": "sim_plugin",
            "description": "Boot a plugin in a temporary in-process harness, run scripted actions or a .sim.toml scenario, disable it cleanly, and return a JSON summary.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the plugin crate directory."
                    },
                    "scenario": {
                        "type": "string",
                        "description": "Path to a .sim.toml scenario file to run instead of scripted actions."
                    },
                    "plugin_type": {
                        "type": "string",
                        "description": "Plugin struct name (for example FooPlugin); auto-detected from src/lib.rs when omitted."
                    },
                    "actions": {
                        "type": "string",
                        "description": "Semicolon-separated action script using join <player>, cmd <player> <command>, tick <count>, place <player> <x> <y> <z> <material> [world], break <player> <x> <y> <z> [world], assert_msg <substring>, quit <player> (default: \"join TestPlayer; tick 5; quit TestPlayer\")."
                    },
                    "host": {
                        "type": "string",
                        "enum": ["live", "bridge-strict"],
                        "description": "Host mode for the temporary harness (defaults to live; bridge-strict exposes only live host stubs to report bridge gaps)."
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            }
        },
        {
            "name": "doctor_plugin",
            "description": "Diagnose the Sunrise SDK toolchain and workspace environment, optionally inspecting a plugin crate path, and return a JSON report.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Optional path to a plugin crate directory to include in diagnostics."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "verify_plugin",
            "description": "Verify a plugin crate end to end and return a JSON verification report with the checks and final status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the plugin crate directory."
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            }
        },
        {
            "name": "audit_java_plugin",
            "description": "Audit a Java plugin directory and return a JSON report.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the Java plugin directory."
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            }
        },
        {
            "name": "compat_matrix",
            "description": "Return the truthful compatibility matrix comparing live_server_host support against sunrise-sdk-bridge status for all 11 host capabilities and 3 production recipes.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }
    ])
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
            reject_unknown_args(
                name,
                args,
                &["name", "out", "capabilities", "variant", "from_audit"],
            )?;
            let plugin_name = require_str(args, "name")?;
            let out = optional_str(args, "out")?;
            let variant = match optional_str(args, "variant")? {
                Some(raw) => {
                    Some(scaffold::ScaffoldVariant::parse(raw).map_err(ToolError::InvalidParams)?)
                }
                None => None,
            };
            let from_audit = optional_str(args, "from_audit")?;
            let selected = parse_capabilities_arg(args)?;
            let result = if let Some(audit_path) = from_audit {
                let output_dir = out.unwrap_or(plugin_name);
                scaffold::scaffold_from_audit_with_variant(
                    Path::new(output_dir),
                    Path::new(audit_path),
                    variant,
                )
                .map_err(ToolError::Execution)?
            } else {
                scaffold::scaffold_plugin_with_variant(
                    plugin_name,
                    out.map(Path::new),
                    &selected,
                    variant.unwrap_or(scaffold::ScaffoldVariant::Standard),
                )
                .map_err(ToolError::Execution)?
            };
            serde_json::to_value(result).map_err(|err| ToolError::Execution(err.to_string()))
        }
        "lookup_capability" => {
            reject_unknown_args(name, args, &["capability", "search"])?;
            if let Some(query) = optional_str(args, "search")? {
                if query.trim().is_empty() {
                    return Err(ToolError::InvalidParams(
                        "argument `search` must not be empty".to_owned(),
                    ));
                }
                let matches = capabilities::search_capabilities(query);
                return Ok(json!({ "query": query, "matches": matches }));
            }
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
            reject_unknown_args(name, args, &["plugin_dir", "out", "release", "locked"])?;
            let plugin_dir = require_str(args, "plugin_dir")?;
            let out = require_str(args, "out")?;
            let release = optional_bool(args, "release")?.unwrap_or(false);
            let locked = optional_bool(args, "locked")?.unwrap_or(false);
            let result = pack::pack_plugin_with_options(
                Path::new(plugin_dir),
                Path::new(out),
                release,
                locked,
            )
            .map_err(ToolError::Execution)?;
            serde_json::to_value(result).map_err(|err| ToolError::Execution(err.to_string()))
        }
        "sim_plugin" => {
            reject_unknown_args(
                name,
                args,
                &["path", "scenario", "plugin_type", "actions", "host"],
            )?;
            let path = require_str(args, "path")?;
            let scenario = optional_str(args, "scenario")?;
            let plugin_type = optional_str(args, "plugin_type")?;
            let actions = optional_str(args, "actions")?;
            let host = match optional_str(args, "host")? {
                Some(raw) => Some(sim::SimHostMode::parse(raw).map_err(ToolError::InvalidParams)?),
                None => None,
            };
            let result = if let Some(scenario) = scenario {
                if plugin_type.is_some() || actions.is_some() {
                    return Err(ToolError::InvalidParams(
                        "Invalid params: `scenario` cannot be combined with `plugin_type` or `actions`"
                            .to_owned(),
                    ));
                }
                if host.is_some() {
                    return Err(ToolError::InvalidParams(
                        "Invalid params: `scenario` cannot be combined with `host`".to_owned(),
                    ));
                }
                sim::run_sim_scenario(Path::new(path), Path::new(scenario))
            } else if let Some(host_mode) = host {
                sim::sim_plugin_with_host(
                    Path::new(path),
                    plugin_type,
                    actions.unwrap_or("join TestPlayer; tick 5; quit TestPlayer"),
                    host_mode,
                )
            } else {
                sim::sim_plugin(Path::new(path), plugin_type, actions)
            }
            .map_err(ToolError::Execution)?;
            serde_json::to_value(result).map_err(|err| ToolError::Execution(err.to_string()))
        }
        "doctor_plugin" => {
            reject_unknown_args(name, args, &["path"])?;
            let path = optional_str(args, "path")?;
            let report = crate::doctor::run_doctor(path.map(Path::new));
            serde_json::to_value(report).map_err(|err| ToolError::Execution(err.to_string()))
        }
        "verify_plugin" => {
            reject_unknown_args(name, args, &["path"])?;
            let path = require_str(args, "path")?;
            let report =
                crate::verify::run_verify(Path::new(path)).map_err(ToolError::Execution)?;
            serde_json::to_value(report).map_err(|err| ToolError::Execution(err.to_string()))
        }
        "audit_java_plugin" => {
            reject_unknown_args(name, args, &["path"])?;
            let path = require_str(args, "path")?;
            let report = crate::java_audit::audit_java_plugin(Path::new(path))
                .map_err(ToolError::Execution)?;
            serde_json::to_value(report).map_err(|err| ToolError::Execution(err.to_string()))
        }
        "compat_matrix" => {
            reject_unknown_args(name, args, &[])?;
            Ok(capabilities::compat_matrix())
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

const MAX_MCP_OUTPUT_BYTES: usize = 32 * 1024;

fn truncate_output_fields(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, entry) in map.iter_mut() {
                if (key.as_str() == "stdout" || key.as_str() == "stderr") && entry.is_string() {
                    let text = entry.as_str().unwrap_or_default();
                    let truncated = check::truncate_output(text, MAX_MCP_OUTPUT_BYTES);
                    if truncated != text {
                        *entry = Value::String(truncated);
                    }
                    continue;
                }
                truncate_output_fields(entry);
            }
        }
        Value::Array(items) => {
            for item in items {
                truncate_output_fields(item);
            }
        }
        _ => {}
    }
}

fn tool_success(mut value: Value, include_structured: bool) -> Value {
    truncate_output_fields(&mut value);
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
    let mut result = json!({
        "content": [
            {
                "type": "text",
                "text": text
            }
        ],
        "isError": false
    });
    if include_structured {
        result["structuredContent"] = value;
    }
    result
}

fn tool_error(tool: &str, message: &str, include_structured: bool) -> Value {
    let payload = json!({
        "code": "execution_failed",
        "stage": tool,
        "message": message,
        "hint": format!(
            "Verify the arguments and target path for `{tool}` and retry; call doctor_plugin if the toolchain looks misconfigured."
        )
    });
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    let mut result = json!({
        "content": [
            {
                "type": "text",
                "text": text
            }
        ],
        "isError": true
    });
    if include_structured {
        result["structuredContent"] = payload;
    }
    result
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
        assert_eq!(response["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(response["result"]["serverInfo"]["name"], "sunrise-plugin");
        assert!(response["result"]["capabilities"]["tools"].is_object());
        assert!(response["result"]["capabilities"]["resources"].is_object());
        assert!(response["result"]["capabilities"]["prompts"].is_object());

        let default_response = request(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "initialize",
            "params": {
                "protocolVersion": "2026-99-99",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1.0.0"}
            }
        }))
        .unwrap_or_else(|| panic!("initialize must respond"));
        assert_eq!(default_response["result"]["protocolVersion"], "2025-06-18");
    }

    #[test]
    fn negotiated_protocol_controls_structured_content() {
        let mut modern = McpServer::new();
        let init = modern
            .handle_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {"protocolVersion": "2025-06-18"}
                })
                .to_string(),
            )
            .unwrap_or_else(|| panic!("initialize must respond"));
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        let modern_call = modern
            .handle_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {"name": "lookup_capability", "arguments": {"capability": "batch"}}
                })
                .to_string(),
            )
            .unwrap_or_else(|| panic!("tools/call must respond"));
        assert!(modern_call["result"]["structuredContent"].is_object());

        let mut legacy = McpServer::new();
        let legacy_init = legacy
            .handle_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {"protocolVersion": "2024-11-05"}
                })
                .to_string(),
            )
            .unwrap_or_else(|| panic!("initialize must respond"));
        assert_eq!(legacy_init["result"]["protocolVersion"], "2024-11-05");
        let legacy_call = legacy
            .handle_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {"name": "lookup_capability", "arguments": {"capability": "batch"}}
                })
                .to_string(),
            )
            .unwrap_or_else(|| panic!("tools/call must respond"));
        assert!(legacy_call["result"].get("structuredContent").is_none());
        assert_eq!(legacy_call["result"]["isError"], false);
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
    fn tools_list_exposes_all_nine_tools_with_object_schemas() {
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
        assert_eq!(tools.len(), 9);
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
            "doctor_plugin",
            "verify_plugin",
            "audit_java_plugin",
            "compat_matrix",
        ] {
            assert!(names.contains(&expected), "missing tool {expected}");
        }
        for tool in &tools {
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            assert!(tool["description"].as_str().is_some());
        }
        let doctor_tool = tools
            .iter()
            .find(|tool| tool["name"] == "doctor_plugin")
            .cloned()
            .unwrap_or_else(|| panic!("doctor_plugin tool must exist"));
        assert!(doctor_tool["inputSchema"]["properties"]["path"].is_object());
        assert!(doctor_tool["inputSchema"].get("required").is_none());
        let verify_tool = tools
            .iter()
            .find(|tool| tool["name"] == "verify_plugin")
            .cloned()
            .unwrap_or_else(|| panic!("verify_plugin tool must exist"));
        assert!(verify_tool["inputSchema"]["properties"]["path"].is_object());
        assert_eq!(verify_tool["inputSchema"]["required"], json!(["path"]));
        let scaffold_tool = tools
            .iter()
            .find(|tool| tool["name"] == "scaffold_plugin")
            .cloned()
            .unwrap_or_else(|| panic!("scaffold_plugin tool must exist"));
        let scaffold_properties = &scaffold_tool["inputSchema"]["properties"];
        assert!(scaffold_properties["variant"].is_object());
        assert!(scaffold_properties["from_audit"].is_object());
        let lookup_tool = tools
            .iter()
            .find(|tool| tool["name"] == "lookup_capability")
            .cloned()
            .unwrap_or_else(|| panic!("lookup_capability tool must exist"));
        assert!(lookup_tool["inputSchema"]["properties"]["search"].is_object());
        let sim_tool = tools
            .iter()
            .find(|tool| tool["name"] == "sim_plugin")
            .cloned()
            .unwrap_or_else(|| panic!("sim_plugin tool must exist"));
        let properties = &sim_tool["inputSchema"]["properties"];
        assert!(properties["path"].is_object());
        assert!(properties["scenario"].is_object());
        assert!(properties["plugin_type"].is_object());
        assert!(properties["actions"].is_object());
        assert!(properties["host"].is_object());
        assert_eq!(sim_tool["inputSchema"]["required"], json!(["path"]));
        let compat_tool = tools
            .iter()
            .find(|tool| tool["name"] == "compat_matrix")
            .cloned()
            .unwrap_or_else(|| panic!("compat_matrix tool must exist"));
        assert!(compat_tool["inputSchema"].get("required").is_none());
        assert_eq!(compat_tool["inputSchema"]["additionalProperties"], false);
        let audit_tool = tools
            .iter()
            .find(|tool| tool["name"] == "audit_java_plugin")
            .cloned()
            .unwrap_or_else(|| panic!("audit_java_plugin tool must exist"));
        assert!(audit_tool["inputSchema"]["properties"]["path"].is_object());
        assert_eq!(audit_tool["inputSchema"]["required"], json!(["path"]));
        assert_eq!(audit_tool["inputSchema"]["additionalProperties"], false);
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

        let scenario_conflict = request(json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": {
                "name": "sim_plugin",
                "arguments": {
                    "path": "/definitely/missing",
                    "scenario": "/tmp/demo.sim.toml",
                    "actions": "tick 1"
                }
            }
        }))
        .unwrap_or_else(|| panic!("invalid params response"));
        assert_eq!(scenario_conflict["error"]["code"], -32602);

        let missing_scenario = request(json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "tools/call",
            "params": {
                "name": "sim_plugin",
                "arguments": {
                    "path": "/definitely/missing",
                    "scenario": "/definitely/missing.sim.toml"
                }
            }
        }))
        .unwrap_or_else(|| panic!("execution error response"));
        assert_eq!(missing_scenario["result"]["isError"], true);
        let text = missing_scenario["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains("failed to read"), "unexpected error: {text}");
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
            response["result"]["structuredContent"], capability,
            "structuredContent must mirror the JSON text payload"
        );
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
            ("doctor_plugin", json!({"path": "/tmp/demo", "extra": true})),
            ("verify_plugin", json!({"path": "/tmp/demo", "extra": true})),
            (
                "audit_java_plugin",
                json!({"path": "/tmp/demo", "extra": true}),
            ),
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

    #[test]
    fn resources_list_advertises_skill_docs_compat_and_every_capability() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "resources/list"
        }))
        .unwrap_or_else(|| panic!("resources/list must respond"));
        let resources = response["result"]["resources"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let uris: Vec<&str> = resources
            .iter()
            .filter_map(|resource| resource["uri"].as_str())
            .collect();
        assert!(uris.contains(&"sunrise://skill"));
        assert!(uris.contains(&"sunrise://llms.txt"));
        assert!(uris.contains(&"sunrise://compat"));
        assert_eq!(resources.len(), 3 + capabilities::all().len());
        for capability in capabilities::all() {
            let id = capability.id;
            let uri = format!("sunrise://capability/{id}");
            assert!(uris.contains(&uri.as_str()), "missing resource {uri}");
        }
    }

    #[test]
    fn resources_read_compat_returns_full_json_matrix() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "resources/read",
            "params": {"uri": "sunrise://compat"}
        }))
        .unwrap_or_else(|| panic!("resources/read must respond"));
        let contents = response["result"]["contents"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(contents.len(), 1);
        assert_eq!(contents[0]["uri"], "sunrise://compat");
        assert_eq!(contents[0]["mimeType"], "application/json");
        let text = contents[0]["text"].as_str().unwrap_or_default();
        let matrix: Value =
            serde_json::from_str(text).unwrap_or_else(|err| panic!("invalid compat JSON: {err}"));
        let rows = matrix.as_array().cloned().unwrap_or_default();
        assert_eq!(rows.len(), 14);
        let batch = rows
            .iter()
            .find(|row| row["id"] == "batch")
            .cloned()
            .unwrap_or_else(|| panic!("batch row missing"));
        assert_eq!(batch["sunrise_sdk_bridge"], "bridge-gap");
        assert_eq!(batch["live_server_host"], "supported");
        assert_eq!(batch["trait_name"], "BatchHost");
        assert_eq!(batch["owner_method"], "batch_owner()");
        let recipe = rows
            .iter()
            .find(|row| row["id"] == "multitick_scheduler")
            .cloned()
            .unwrap_or_else(|| panic!("recipe row missing"));
        assert_eq!(recipe["sunrise_sdk_bridge"], "bridge-gap");
        let persistence = rows
            .iter()
            .find(|row| row["id"] == "crash_safe_persistence")
            .cloned()
            .unwrap_or_else(|| panic!("persistence row missing"));
        assert_eq!(persistence["sunrise_sdk_bridge"], "partial");
    }

    #[test]
    fn resources_read_capability_resolves_one_entry_and_rejects_unknown() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "resources/read",
            "params": {"uri": "sunrise://capability/world_uuid_guard"}
        }))
        .unwrap_or_else(|| panic!("resources/read must respond"));
        let text = response["result"]["contents"][0]["text"]
            .as_str()
            .unwrap_or_default();
        let capability: Value =
            serde_json::from_str(text).unwrap_or_else(|err| panic!("invalid resource JSON: {err}"));
        assert_eq!(capability["id"], "world_uuid_guard");
        assert_eq!(capability["bridge_status"], "partial");

        let missing = request(json!({
            "jsonrpc": "2.0",
            "id": 23,
            "method": "resources/read",
            "params": {"uri": "sunrise://capability/nope"}
        }))
        .unwrap_or_else(|| panic!("invalid resource response"));
        assert_eq!(missing["error"]["code"], -32002);

        let unknown_uri = request(json!({
            "jsonrpc": "2.0",
            "id": 27,
            "method": "resources/read",
            "params": {"uri": "sunrise://nope"}
        }))
        .unwrap_or_else(|| panic!("invalid resource response"));
        assert_eq!(unknown_uri["error"]["code"], -32002);
    }

    #[test]
    fn prompts_list_advertises_all_prompts() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 24,
            "method": "prompts/list"
        }))
        .unwrap_or_else(|| panic!("prompts/list must respond"));
        let prompts = response["result"]["prompts"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(prompts.len(), 3);
        let names: Vec<&str> = prompts
            .iter()
            .filter_map(|prompt| prompt["name"].as_str())
            .collect();
        for expected in ["build-plugin", "port-java-plugin", "fix-diagnostics"] {
            assert!(names.contains(&expected), "missing prompt {expected}");
        }
        let build = prompts
            .iter()
            .find(|prompt| prompt["name"] == "build-plugin")
            .cloned()
            .unwrap_or_else(|| panic!("build-plugin prompt missing"));
        let arguments = build["arguments"].as_array().cloned().unwrap_or_default();
        let argument_names: Vec<&str> = arguments
            .iter()
            .filter_map(|argument| argument["name"].as_str())
            .collect();
        assert!(argument_names.contains(&"name"));
        assert!(argument_names.contains(&"capabilities"));
    }

    #[test]
    fn prompts_get_build_plugin_returns_step_by_step_prompt() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 25,
            "method": "prompts/get",
            "params": {
                "name": "build-plugin",
                "arguments": {"name": "demo-plugin", "capabilities": "display,loot"}
            }
        }))
        .unwrap_or_else(|| panic!("prompts/get must respond"));
        let messages = response["result"]["messages"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["role"], "user");
        let text = messages[0]["content"]["text"].as_str().unwrap_or_default();
        assert!(text.contains("demo-plugin"));
        assert!(text.contains("display,loot"));
        assert!(text.contains("scaffold_plugin"));
        assert!(text.contains("lookup_capability"));
        assert!(text.contains("check_plugin"));
        assert!(text.contains("sim_plugin"));
        assert!(text.contains("verify_plugin"));
        assert!(text.contains("pack_smod"));
    }

    #[test]
    fn tools_call_verify_and_audit_java_require_path() {
        for tool in ["verify_plugin", "audit_java_plugin"] {
            let response = request(json!({
                "jsonrpc": "2.0",
                "id": 26,
                "method": "tools/call",
                "params": {
                    "name": tool,
                    "arguments": {}
                }
            }))
            .unwrap_or_else(|| panic!("invalid params response"));
            assert_eq!(response["error"]["code"], -32602, "tool {tool}");
        }
    }

    #[test]
    fn tools_call_lookup_capability_supports_search() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 30,
            "method": "tools/call",
            "params": {
                "name": "lookup_capability",
                "arguments": {"search": "DISPLAY"}
            }
        }))
        .unwrap_or_else(|| panic!("tools/call must respond"));
        assert_eq!(response["result"]["isError"], false);
        let search = response["result"]["structuredContent"].clone();
        assert_eq!(search["query"], "DISPLAY");
        let matches = search["matches"].as_array().cloned().unwrap_or_default();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0]["id"], "display");

        let empty = request(json!({
            "jsonrpc": "2.0",
            "id": 31,
            "method": "tools/call",
            "params": {
                "name": "lookup_capability",
                "arguments": {"search": "   "}
            }
        }))
        .unwrap_or_else(|| panic!("invalid params response"));
        assert_eq!(empty["error"]["code"], -32602);
    }

    #[test]
    fn tools_call_compat_matrix_reports_truthful_bridge_statuses() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 32,
            "method": "tools/call",
            "params": {"name": "compat_matrix", "arguments": {}}
        }))
        .unwrap_or_else(|| panic!("tools/call must respond"));
        assert_eq!(response["result"]["isError"], false);
        let rows = response["result"]["structuredContent"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(rows.len(), 14);
        for row in &rows {
            let id = row["id"].as_str().unwrap_or_default();
            if id == "crash_safe_persistence" || id == "world_uuid_guard" {
                assert_eq!(row["sunrise_sdk_bridge"], "partial", "id {id}");
            } else {
                assert_eq!(row["sunrise_sdk_bridge"], "bridge-gap", "id {id}");
            }
            assert_eq!(row["live_server_host"], "supported", "id {id}");
        }
    }

    #[test]
    fn resources_templates_list_advertises_capability_template() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 33,
            "method": "resources/templates/list"
        }))
        .unwrap_or_else(|| panic!("resources/templates/list must respond"));
        let templates = response["result"]["resourceTemplates"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(templates.len(), 1);
        assert_eq!(templates[0]["uriTemplate"], "sunrise://capability/{id}");
        assert_eq!(templates[0]["mimeType"], "application/json");
    }

    #[test]
    fn prompts_get_port_java_and_fix_diagnostics_return_workflows() {
        let port = request(json!({
            "jsonrpc": "2.0",
            "id": 34,
            "method": "prompts/get",
            "params": {
                "name": "port-java-plugin",
                "arguments": {"path": "/tmp/JavaPlugin", "name": "ported"}
            }
        }))
        .unwrap_or_else(|| panic!("prompts/get must respond"));
        let text = port["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains("/tmp/JavaPlugin"));
        assert!(text.contains("ported"));
        for tool in [
            "audit_java_plugin",
            "scaffold_plugin",
            "check_plugin",
            "sim_plugin",
            "verify_plugin",
        ] {
            assert!(text.contains(tool), "missing {tool} in prompt");
        }
        assert!(text.find("audit_java_plugin") < text.find("scaffold_plugin"));
        assert!(text.find("scaffold_plugin") < text.find("check_plugin"));
        assert!(text.find("check_plugin") < text.find("sim_plugin"));
        assert!(text.find("sim_plugin") < text.find("verify_plugin"));

        let fix = request(json!({
            "jsonrpc": "2.0",
            "id": 35,
            "method": "prompts/get",
            "params": {
                "name": "fix-diagnostics",
                "arguments": {"path": "/tmp/demo"}
            }
        }))
        .unwrap_or_else(|| panic!("prompts/get must respond"));
        let text = fix["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains("/tmp/demo"));
        assert!(text.contains("check_plugin"));
        assert!(text.contains("doctor_plugin"));
        assert!(text.contains("verify_plugin"));
    }

    #[test]
    fn tools_call_execution_errors_return_structured_payload() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 36,
            "method": "tools/call",
            "params": {
                "name": "sim_plugin",
                "arguments": {"path": "/definitely/missing"}
            }
        }))
        .unwrap_or_else(|| panic!("execution error response"));
        assert_eq!(response["result"]["isError"], true);
        let structured = &response["result"]["structuredContent"];
        assert_eq!(structured["code"], "execution_failed");
        assert_eq!(structured["stage"], "sim_plugin");
        assert!(
            structured["message"]
                .as_str()
                .unwrap_or_default()
                .contains("does not exist")
        );
        assert!(
            structured["hint"]
                .as_str()
                .is_some_and(|hint| !hint.is_empty())
        );
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        let parsed: Value =
            serde_json::from_str(text).unwrap_or_else(|err| panic!("invalid error JSON: {err}"));
        assert_eq!(parsed, *structured);
    }

    #[test]
    fn tools_call_sim_plugin_validates_host_mode() {
        let bad_host = request(json!({
            "jsonrpc": "2.0",
            "id": 37,
            "method": "tools/call",
            "params": {
                "name": "sim_plugin",
                "arguments": {"path": "/definitely/missing", "host": "staging"}
            }
        }))
        .unwrap_or_else(|| panic!("invalid params response"));
        assert_eq!(bad_host["error"]["code"], -32602);

        let conflict = request(json!({
            "jsonrpc": "2.0",
            "id": 38,
            "method": "tools/call",
            "params": {
                "name": "sim_plugin",
                "arguments": {
                    "path": "/definitely/missing",
                    "scenario": "/tmp/demo.sim.toml",
                    "host": "bridge-strict"
                }
            }
        }))
        .unwrap_or_else(|| panic!("invalid params response"));
        assert_eq!(conflict["error"]["code"], -32602);
    }

    #[test]
    fn tools_call_scaffold_plugin_validates_variant_and_from_audit() {
        let bad_variant = request(json!({
            "jsonrpc": "2.0",
            "id": 39,
            "method": "tools/call",
            "params": {
                "name": "scaffold_plugin",
                "arguments": {"name": "demo", "variant": "enterprise"}
            }
        }))
        .unwrap_or_else(|| panic!("invalid params response"));
        assert_eq!(bad_variant["error"]["code"], -32602);

        let missing_audit = request(json!({
            "jsonrpc": "2.0",
            "id": 40,
            "method": "tools/call",
            "params": {
                "name": "scaffold_plugin",
                "arguments": {
                    "name": "demo",
                    "out": "/tmp/never-created-demo",
                    "from_audit": "/definitely/missing-audit.json"
                }
            }
        }))
        .unwrap_or_else(|| panic!("execution error response"));
        assert_eq!(missing_audit["result"]["isError"], true);
        assert_eq!(
            missing_audit["result"]["structuredContent"]["stage"],
            "scaffold_plugin"
        );
    }

    #[test]
    fn tool_success_truncates_stdout_and_stderr_fields() {
        let big = "x".repeat(MAX_MCP_OUTPUT_BYTES + 100);
        let value = json!({"nested": {"stdout": big, "stderr": "ok"}});
        let result = tool_success(value, true);
        let stdout = result["structuredContent"]["nested"]["stdout"]
            .as_str()
            .unwrap_or_default();
        assert!(stdout.len() < MAX_MCP_OUTPUT_BYTES + 100);
        assert!(stdout.contains("truncated"));
        assert_eq!(result["structuredContent"]["nested"]["stderr"], "ok");
    }
}
