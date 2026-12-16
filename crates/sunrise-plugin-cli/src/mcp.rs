#![forbid(unsafe_code)]
//! Line-delimited JSON-RPC 2.0 MCP server exposing the plugin toolkit tools.

use std::io::{self, BufRead, BufWriter, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::contracts::{BenchOptions, JavaAuditReport, ScaffoldVariant, StructuredDiagnostic};
use crate::mcp_budget::{TruncationInfo, bound_json};
use crate::mcp_schema::{ToolName, tool_specs};
use crate::sim::{SimHostMode, run_sim_scenario, sim_plugin, sim_plugin_with_host};
use crate::{bench, capabilities, check, doctor, java_audit, pack, port_slice, scaffold, verify};

const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 2] = ["2025-06-18", "2024-11-05"];
const SKILL_MD: &str = include_str!("../../../skills/sunrise-plugin/SKILL.md");
const LLMS_TXT: &str = include_str!("../../../llms.txt");
const MAX_STRUCTURED_BYTES: usize = 32 * 1024;
const MAX_LEGACY_TEXT_BYTES: usize = 32 * 1024;
const MAX_SUMMARY_BYTES: usize = 8 * 1024;

enum ToolError {
    InvalidParams(String),
    Execution(String),
    NotFound(String),
}

impl ToolError {
    fn execution(message: impl Into<String>) -> Self {
        Self::Execution(message.into())
    }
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
            Ok(value) => ok_response(id, tool_success(name, value, include_structured)),
            Err(ToolError::InvalidParams(message)) => error_response(id, -32602, &message),
            Err(ToolError::Execution(message)) => {
                ok_response(id, tool_error(name, &message, &[], include_structured))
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
            "description": "JSON compatibility matrix for the 11 host capabilities and 7 production recipes.",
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
        },
        {
            "name": "port-business-logic",
            "description": "Guided slice-by-slice workflow for porting Java business logic: extract port slices, implement each slice, run sim_plugin oracle cases, benchmark against the 20 TPS SLO, and verify.",
            "arguments": [
                {
                    "name": "java_dir",
                    "description": "Path to the Java plugin directory to slice (defaults to .).",
                    "required": false
                },
                {
                    "name": "plugin_dir",
                    "description": "Path to the target Sunrise plugin crate directory (defaults to .).",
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
        "port-business-logic" => {
            let outcome = (|| -> Result<(String, String), ToolError> {
                reject_unknown_args(
                    "port-business-logic",
                    &arguments,
                    &["java_dir", "plugin_dir"],
                )?;
                let java_dir = prompt_arg(&arguments, "java_dir", ".")?;
                let plugin_dir = prompt_arg(&arguments, "plugin_dir", ".")?;
                let prompt = port_business_logic_prompt(&java_dir, &plugin_dir);
                Ok((
                    prompt,
                    format!(
                        "Guided slice-by-slice porting workflow for {java_dir} into {plugin_dir}."
                    ),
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
1. Call `port_java_to_scaffold` with `java_dir` = \"{java_path}\" and `name` = \"{plugin_name}\" to audit the Java plugin and generate the clean-room Rust crate in one step (optionally pass `variant`, `capabilities`, or `out_dir`; call `audit_java_plugin` first only if you want to inspect the report or pass it as inline `audit_report` JSON).\n\
2. Call `check_plugin` on the generated plugin path (use `run_cargo` = true when cargo is available) and fix every diagnostic.\n\
3. Implement the ported behavior and verify it with `sim_plugin` scripted actions (or a .sim.toml scenario); use `host` = \"bridge-strict\" to detect reliance on bridge-gap capabilities.\n\
4. Call `verify_plugin` on the ported crate and resolve every remaining issue before packing with `pack_smod`."
    )
}

fn port_business_logic_prompt(java_dir: &str, plugin_dir: &str) -> String {
    format!(
        "Port the business logic of the Java plugin at `{java_dir}` into the Sunrise SDK 8.1.2 plugin at `{plugin_dir}` slice by slice.\n\
1. Call `extract_port_slices` with `java_dir` = \"{java_dir}\" (optionally pass `out_dir`) to get atomic scheduled-task, command, and event-handler slices with dependencies and SDK targets.\n\
2. Implement the slices in order in `{plugin_dir}`, honoring `depends_on` and using `lookup_capability` for each slice's SDK targets; never use `unsafe` or invent non-SDK APIs.\n\
3. Run the `sim_plugin` oracle cases in the plugin's `sim.toml` (including permission-denied and permission-granted cases) and fix mismatches in behavior or messages.\n\
4. Call `bench_plugin` with `path` = \"{plugin_dir}\" and check that 20 TPS SLO targets hold (`ok` is true and `slo_violations` is empty).\n\
5. Call `verify_plugin` on `{plugin_dir}` and resolve every remaining issue before packing with `pack_smod`."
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
    let definitions: Vec<Value> = tool_specs()
        .into_iter()
        .map(|spec| {
            json!({
                "name": spec.tool_name,
                "description": spec.description,
                "inputSchema": spec.input_schema,
                "outputSchema": spec.output_schema,
                "annotations": serde_json::to_value(spec.annotations).unwrap_or_else(|_| json!({}))
            })
        })
        .collect();
    Value::Array(definitions)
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
    let Some(tool) = ToolName::parse(name) else {
        return Err(ToolError::InvalidParams(format!("unknown tool '{name}'")));
    };
    match tool {
        ToolName::ScaffoldPlugin => call_scaffold_plugin(args),
        ToolName::PortJavaToScaffold => call_port_java_to_scaffold(args),
        ToolName::LookupCapability => call_lookup_capability(args),
        ToolName::CheckPlugin => call_check_plugin(args),
        ToolName::PackSmod => call_pack_smod(args),
        ToolName::SimPlugin => call_sim_plugin(args),
        ToolName::DoctorPlugin => call_doctor_plugin(args),
        ToolName::VerifyPlugin => call_verify_plugin(args),
        ToolName::AuditJavaPlugin => call_audit_java_plugin(args),
        ToolName::CompatMatrix => {
            reject_unknown_args(name, args, &[])?;
            Ok(json!({ "matrix": capabilities::compat_matrix() }))
        }
        ToolName::BenchPlugin => call_bench_plugin(args),
        ToolName::ExtractPortSlices => call_extract_port_slices(args),
    }
}

fn call_scaffold_plugin(args: &Value) -> Result<Value, ToolError> {
    let tool = ToolName::ScaffoldPlugin.as_str();
    reject_unknown_args(
        tool,
        args,
        &[
            "name",
            "out",
            "capabilities",
            "variant",
            "from_audit",
            "java_dir",
            "audit_report",
        ],
    )?;
    let name_override = optional_nonempty_str(args, "name")?;
    let out = optional_nonempty_str(args, "out")?;
    let variant = parse_optional_variant(args)?;
    let capabilities_override = parse_optional_capabilities(args)?;
    let from_audit = optional_nonempty_str(args, "from_audit")?;
    let java_dir = optional_nonempty_str(args, "java_dir")?;
    let audit_report_present = args
        .get("audit_report")
        .is_some_and(|value| !value.is_null());
    let source_count = usize::from(from_audit.is_some())
        + usize::from(java_dir.is_some())
        + usize::from(audit_report_present);
    if source_count > 1 {
        return Err(ToolError::InvalidParams(
            "Invalid params: provide only one of `from_audit`, `java_dir`, or `audit_report`"
                .to_owned(),
        ));
    }
    let result = if let Some(path) = from_audit {
        let report = read_audit_report_path(path)?;
        let output_dir =
            resolve_output_dir(out, name_override, Some(&report)).map_err(ToolError::execution)?;
        scaffold::scaffold_from_report_with_variant(
            Path::new(&output_dir),
            &report,
            name_override,
            capabilities_override.as_deref(),
            variant,
        )
        .map_err(ToolError::execution)?
    } else if let Some(java_dir) = java_dir {
        return scaffold_from_java_dir_source(
            java_dir,
            out,
            name_override,
            capabilities_override.as_deref(),
            variant,
        );
    } else if audit_report_present {
        let report = parse_inline_audit_report(args.get("audit_report").unwrap_or(&Value::Null))?;
        let output_dir =
            resolve_output_dir(out, name_override, Some(&report)).map_err(ToolError::execution)?;
        scaffold::scaffold_from_report_with_variant(
            Path::new(&output_dir),
            &report,
            name_override,
            capabilities_override.as_deref(),
            variant,
        )
        .map_err(ToolError::execution)?
    } else {
        let name = name_override.ok_or_else(|| {
            ToolError::InvalidParams(
                "missing required argument `name` (or provide `from_audit`, `java_dir`, or `audit_report`)"
                    .to_owned(),
            )
        })?;
        scaffold::scaffold_plugin_with_variant(
            name,
            out.map(Path::new),
            &capabilities_override.unwrap_or_default(),
            variant.unwrap_or(ScaffoldVariant::Standard),
        )
        .map_err(ToolError::execution)?
    };
    serde_json::to_value(result).map_err(|err| ToolError::execution(err.to_string()))
}

fn call_port_java_to_scaffold(args: &Value) -> Result<Value, ToolError> {
    let tool = ToolName::PortJavaToScaffold.as_str();
    reject_unknown_args(
        tool,
        args,
        &[
            "java_dir",
            "audit_report",
            "name",
            "out_dir",
            "capabilities",
            "variant",
        ],
    )?;
    let name_override = optional_nonempty_str(args, "name")?;
    let out_dir = optional_nonempty_str(args, "out_dir")?;
    let variant = parse_optional_variant(args)?;
    let capabilities_override = parse_optional_capabilities(args)?;
    let java_dir = optional_nonempty_str(args, "java_dir")?;
    let audit_report_present = args
        .get("audit_report")
        .is_some_and(|value| !value.is_null());
    match (java_dir, audit_report_present) {
        (Some(_), true) => Err(ToolError::InvalidParams(
            "Invalid params: provide either `java_dir` or `audit_report`, not both".to_owned(),
        )),
        (None, false) => Err(ToolError::InvalidParams(
            "missing required argument `java_dir` or `audit_report`".to_owned(),
        )),
        (Some(java_dir), false) => scaffold_from_java_dir_source(
            java_dir,
            out_dir,
            name_override,
            capabilities_override.as_deref(),
            variant,
        ),
        (None, true) => {
            let report =
                parse_inline_audit_report(args.get("audit_report").unwrap_or(&Value::Null))?;
            let output_dir = resolve_output_dir(out_dir, name_override, Some(&report))
                .map_err(ToolError::execution)?;
            let result = scaffold::scaffold_from_report_with_variant(
                Path::new(&output_dir),
                &report,
                name_override,
                capabilities_override.as_deref(),
                variant,
            )
            .map_err(ToolError::execution)?;
            serde_json::to_value(result).map_err(|err| ToolError::execution(err.to_string()))
        }
    }
}

fn scaffold_from_java_dir_source(
    java_dir: &str,
    out: Option<&str>,
    name_override: Option<&str>,
    capabilities_override: Option<&[String]>,
    variant: Option<ScaffoldVariant>,
) -> Result<Value, ToolError> {
    let result = if let Some(out_dir) = out {
        scaffold::scaffold_from_java_dir(
            Path::new(out_dir),
            Path::new(java_dir),
            name_override,
            capabilities_override,
            variant,
        )
        .map_err(ToolError::execution)?
    } else if let Some(name) = name_override {
        scaffold::scaffold_from_java_dir(
            Path::new(name),
            Path::new(java_dir),
            Some(name),
            capabilities_override,
            variant,
        )
        .map_err(ToolError::execution)?
    } else {
        let report =
            java_audit::audit_java_plugin(Path::new(java_dir)).map_err(ToolError::execution)?;
        let output_dir =
            resolve_output_dir(None, None, Some(&report)).map_err(ToolError::execution)?;
        scaffold::scaffold_from_report_with_variant(
            Path::new(&output_dir),
            &report,
            None,
            capabilities_override,
            variant,
        )
        .map_err(ToolError::execution)?
    };
    serde_json::to_value(result).map_err(|err| ToolError::execution(err.to_string()))
}

fn resolve_output_dir(
    out_dir: Option<&str>,
    name_override: Option<&str>,
    report: Option<&JavaAuditReport>,
) -> Result<PathBuf, String> {
    if let Some(out_dir) = out_dir {
        return Ok(PathBuf::from(out_dir));
    }
    if let Some(name) = name_override {
        return Ok(PathBuf::from(name));
    }
    let report = report.ok_or_else(|| "missing output directory".to_owned())?;
    let raw = report
        .plugin_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| {
            "audit report is missing plugin_name; provide `name` or `out_dir`".to_owned()
        })?;
    Ok(PathBuf::from(sanitize_plugin_name(raw)?))
}

fn sanitize_plugin_name(raw: &str) -> Result<String, String> {
    let mut sanitized = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            sanitized.push(ch);
        } else if (ch.is_ascii_whitespace() || ch == '.')
            && !sanitized.is_empty()
            && !sanitized.ends_with('-')
        {
            sanitized.push('-');
        }
    }
    let trimmed = sanitized.trim_matches('-');
    if trimmed.is_empty() {
        return Err(format!(
            "audit plugin_name '{raw}' cannot be converted into a valid plugin name"
        ));
    }
    let name = if trimmed
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
    {
        trimmed.to_owned()
    } else {
        format!("plugin-{trimmed}")
    };
    scaffold::validate_plugin_name(&name)?;
    Ok(name)
}

fn parse_optional_variant(args: &Value) -> Result<Option<ScaffoldVariant>, ToolError> {
    match optional_str(args, "variant")? {
        Some(raw) => ScaffoldVariant::parse(raw)
            .map(Some)
            .map_err(ToolError::InvalidParams),
        None => Ok(None),
    }
}

fn parse_optional_capabilities(args: &Value) -> Result<Option<Vec<String>>, ToolError> {
    match args.get("capabilities") {
        None | Some(Value::Null) => Ok(None),
        _ => parse_capabilities_arg(args).map(Some),
    }
}

fn read_audit_report_path(path: &str) -> Result<JavaAuditReport, ToolError> {
    let raw = std::fs::read_to_string(path)
        .map_err(|err| ToolError::execution(format!("failed to read {path}: {err}")))?;
    serde_json::from_str(&raw)
        .map_err(|err| ToolError::execution(format!("invalid audit JSON in {path}: {err}")))
}

fn parse_inline_audit_report(raw: &Value) -> Result<JavaAuditReport, ToolError> {
    match raw {
        Value::Object(_) => serde_json::from_value(raw.clone()).map_err(|err| {
            ToolError::execution(format!("invalid audit_report JSON object: {err}"))
        }),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Err(ToolError::InvalidParams(
                    "argument `audit_report` must not be empty".to_owned(),
                ));
            }
            match serde_json::from_str::<JavaAuditReport>(trimmed) {
                Ok(report) => Ok(report),
                Err(parse_err) => {
                    let path = Path::new(trimmed);
                    if path.exists() {
                        let content = std::fs::read_to_string(path).map_err(|err| {
                            ToolError::execution(format!(
                                "failed to read audit report {}: {err}",
                                path.display()
                            ))
                        })?;
                        serde_json::from_str::<JavaAuditReport>(&content).map_err(|err| {
                            ToolError::execution(format!(
                                "invalid audit JSON in {}: {err}",
                                path.display()
                            ))
                        })
                    } else {
                        Err(ToolError::execution(format!(
                            "invalid inline audit_report JSON: {parse_err}"
                        )))
                    }
                }
            }
        }
        _ => Err(ToolError::InvalidParams(
            "argument `audit_report` must be a JSON object or a JSON string".to_owned(),
        )),
    }
}

fn call_lookup_capability(args: &Value) -> Result<Value, ToolError> {
    let name = ToolName::LookupCapability.as_str();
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
        serde_json::to_value(capability).map_err(|err| ToolError::execution(err.to_string()))
    } else {
        Err(ToolError::InvalidParams(format!(
            "unknown capability '{requested}'; valid capabilities: {}",
            capabilities::ids().join(", ")
        )))
    }
}

fn call_check_plugin(args: &Value) -> Result<Value, ToolError> {
    let name = ToolName::CheckPlugin.as_str();
    reject_unknown_args(name, args, &["path", "run_cargo"])?;
    let path = require_str(args, "path")?;
    let run_cargo = optional_bool(args, "run_cargo")?.unwrap_or(false);
    let report = check::check_plugin(Path::new(path), run_cargo).map_err(ToolError::execution)?;
    serde_json::to_value(report).map_err(|err| ToolError::execution(err.to_string()))
}

fn call_pack_smod(args: &Value) -> Result<Value, ToolError> {
    let name = ToolName::PackSmod.as_str();
    reject_unknown_args(name, args, &["plugin_dir", "out", "release", "locked"])?;
    let plugin_dir = require_str(args, "plugin_dir")?;
    let out = require_str(args, "out")?;
    let release = optional_bool(args, "release")?.unwrap_or(false);
    let locked = optional_bool(args, "locked")?.unwrap_or(false);
    let result =
        pack::pack_plugin_with_options(Path::new(plugin_dir), Path::new(out), release, locked)
            .map_err(ToolError::execution)?;
    serde_json::to_value(result).map_err(|err| ToolError::execution(err.to_string()))
}

fn call_sim_plugin(args: &Value) -> Result<Value, ToolError> {
    let name = ToolName::SimPlugin.as_str();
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
        Some(raw) => Some(SimHostMode::parse(raw).map_err(ToolError::InvalidParams)?),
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
        run_sim_scenario(Path::new(path), Path::new(scenario))
    } else if let Some(host_mode) = host {
        sim_plugin_with_host(
            Path::new(path),
            plugin_type,
            actions.unwrap_or("join TestPlayer; tick 5; quit TestPlayer"),
            host_mode,
        )
    } else {
        sim_plugin(Path::new(path), plugin_type, actions)
    }
    .map_err(ToolError::execution)?;
    serde_json::to_value(result).map_err(|err| ToolError::execution(err.to_string()))
}

fn call_doctor_plugin(args: &Value) -> Result<Value, ToolError> {
    let name = ToolName::DoctorPlugin.as_str();
    reject_unknown_args(name, args, &["path"])?;
    let path = optional_str(args, "path")?;
    let report = doctor::run_doctor(path.map(Path::new));
    serde_json::to_value(report).map_err(|err| ToolError::execution(err.to_string()))
}

fn call_verify_plugin(args: &Value) -> Result<Value, ToolError> {
    let name = ToolName::VerifyPlugin.as_str();
    reject_unknown_args(name, args, &["path"])?;
    let path = require_str(args, "path")?;
    let report = verify::run_verify(Path::new(path)).map_err(ToolError::execution)?;
    serde_json::to_value(report).map_err(|err| ToolError::execution(err.to_string()))
}

fn call_audit_java_plugin(args: &Value) -> Result<Value, ToolError> {
    let name = ToolName::AuditJavaPlugin.as_str();
    reject_unknown_args(name, args, &["path"])?;
    let path = require_str(args, "path")?;
    let report = java_audit::audit_java_plugin(Path::new(path)).map_err(ToolError::execution)?;
    serde_json::to_value(report).map_err(|err| ToolError::execution(err.to_string()))
}

fn call_bench_plugin(args: &Value) -> Result<Value, ToolError> {
    let name = ToolName::BenchPlugin.as_str();
    reject_unknown_args(
        name,
        args,
        &[
            "path",
            "ticks",
            "events_per_tick",
            "slo_p99_ms",
            "slo_max_ms",
            "release",
        ],
    )?;
    let path = require_str(args, "path")?;
    let mut options = BenchOptions::default();
    if let Some(ticks) = optional_u64(args, "ticks")? {
        options.ticks = ticks;
    }
    if let Some(events_per_tick) = optional_u32(args, "events_per_tick")? {
        options.events_per_tick = events_per_tick;
    }
    if let Some(slo_p99_ms) = optional_f64(args, "slo_p99_ms")? {
        options.slo_p99_ms = slo_p99_ms;
    }
    if let Some(slo_max_ms) = optional_f64(args, "slo_max_ms")? {
        options.slo_max_ms = slo_max_ms;
    }
    if let Some(release) = optional_bool(args, "release")? {
        options.release = release;
    }
    options.validate().map_err(ToolError::InvalidParams)?;
    let report = bench::bench_plugin(Path::new(path), &options).map_err(ToolError::execution)?;
    serde_json::to_value(report).map_err(|err| ToolError::execution(err.to_string()))
}

fn call_extract_port_slices(args: &Value) -> Result<Value, ToolError> {
    let name = ToolName::ExtractPortSlices.as_str();
    reject_unknown_args(name, args, &["java_dir", "out_dir"])?;
    let java_dir = require_str(args, "java_dir")?;
    let out_dir = optional_nonempty_str(args, "out_dir")?;
    let mut report =
        port_slice::extract_port_slices(Path::new(java_dir)).map_err(ToolError::execution)?;
    if let Some(out_dir) = out_dir {
        report.written_files = port_slice::write_port_slice_files(&report, Path::new(out_dir))
            .map_err(ToolError::execution)?;
    }
    serde_json::to_value(report).map_err(|err| ToolError::execution(err.to_string()))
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

fn optional_nonempty_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, ToolError> {
    match optional_str(args, key)? {
        Some(value) if value.trim().is_empty() => Err(ToolError::InvalidParams(format!(
            "argument `{key}` must not be empty"
        ))),
        other => Ok(other),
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

fn optional_u64(args: &Value, key: &str) -> Result<Option<u64>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value.as_u64().map(Some).ok_or_else(|| {
            ToolError::InvalidParams(format!("argument `{key}` must be a non-negative integer"))
        }),
        Some(_) => Err(ToolError::InvalidParams(format!(
            "argument `{key}` must be an integer"
        ))),
    }
}

fn optional_u32(args: &Value, key: &str) -> Result<Option<u32>, ToolError> {
    match optional_u64(args, key)? {
        None => Ok(None),
        Some(value) => u32::try_from(value).map(Some).map_err(|_| {
            ToolError::InvalidParams(format!(
                "argument `{key}` is out of range for a 32-bit integer"
            ))
        }),
    }
}

fn optional_f64(args: &Value, key: &str) -> Result<Option<f64>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value.as_f64().map(Some).ok_or_else(|| {
            ToolError::InvalidParams(format!("argument `{key}` must be a finite number"))
        }),
        Some(_) => Err(ToolError::InvalidParams(format!(
            "argument `{key}` must be a number"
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

fn tool_success(tool: &str, value: Value, include_structured: bool) -> Value {
    let (bounded, info) = bound_json(value, MAX_STRUCTURED_BYTES);
    if include_structured {
        let summary = truncate_text(&concise_summary(tool, &bounded, &info), MAX_SUMMARY_BYTES);
        json!({
            "content": [
                {
                    "type": "text",
                    "text": summary
                }
            ],
            "structuredContent": bounded,
            "isError": false
        })
    } else {
        let text = serde_json::to_string(&bounded).unwrap_or_else(|_| bounded.to_string());
        let text = truncate_text(&text, MAX_LEGACY_TEXT_BYTES);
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
}

fn concise_summary(tool: &str, value: &Value, info: &TruncationInfo) -> String {
    let mut lines = vec![format!("{tool}: ok")];
    match value {
        Value::Object(map) => {
            for key in [
                "ok",
                "name",
                "plugin_name",
                "directory",
                "path",
                "variant",
                "output",
                "artifact",
                "complexity",
                "id",
                "title",
                "query",
                "enabled",
                "disabled",
                "actions_executed",
                "ticks_advanced",
                "bridge_strict_mode",
                "mspt_p99_ms",
                "mspt_max_ms",
                "vm_hwm_mib",
                "dropped",
                "total_slices",
            ] {
                if let Some(entry) = map.get(key) {
                    if entry.is_string() || entry.is_boolean() || entry.is_number() {
                        lines.push(format!("{key}: {}", scalar_text(entry)));
                    }
                }
            }
            for key in [
                "checks",
                "errors",
                "diagnostics",
                "capabilities",
                "files",
                "matches",
                "command_results",
                "findings",
                "phases",
                "blockers",
                "matrix",
                "submodules",
                "slices",
                "slo_violations",
                "written_files",
            ] {
                if let Some(Value::Array(items)) = map.get(key) {
                    let mut detail = format!("{key}: {} item(s)", items.len());
                    if key == "checks" {
                        let passed = items
                            .iter()
                            .filter(|item| item.get("passed") == Some(&Value::Bool(true)))
                            .count();
                        let failed = items.len().saturating_sub(passed);
                        detail = format!("{detail} ({passed} passed, {failed} failed)");
                    }
                    lines.push(detail);
                }
            }
            if let Some(Value::Array(items)) = map.get("errors") {
                for error in items.iter().take(3) {
                    lines.push(format!("error: {}", scalar_text(error)));
                }
            }
        }
        Value::Array(items) => lines.push(format!("items: {}", items.len())),
        other => lines.push(format!("value: {}", scalar_text(other))),
    }
    if info.truncated {
        lines.push(format!(
            "truncated: {} -> {} bytes; full bounded result is in structuredContent",
            info.original_bytes, info.returned_bytes
        ));
    } else {
        lines.push(format!("result_bytes: {}", info.returned_bytes));
    }
    lines.push("Full structured result is in structuredContent.".to_owned());
    truncate_text(&lines.join("\n"), MAX_SUMMARY_BYTES)
}

fn scalar_text(value: &Value) -> String {
    let text = match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    truncate_text(&text, 256)
}

fn tool_error(
    tool: &str,
    message: &str,
    diagnostics: &[StructuredDiagnostic],
    include_structured: bool,
) -> Value {
    let hint = format!(
        "Verify the arguments and target path for `{tool}` and retry; call doctor_plugin if the toolchain looks misconfigured."
    );
    let payload = structured_error_payload("execution_failed", tool, message, &hint, diagnostics);
    if include_structured {
        let summary = truncate_text(
            &format!("{tool} failed (execution_failed): {message}\nHint: {hint}"),
            MAX_SUMMARY_BYTES,
        );
        json!({
            "content": [
                {
                    "type": "text",
                    "text": summary
                }
            ],
            "structuredContent": payload,
            "isError": true
        })
    } else {
        let text = serde_json::to_string(&payload).unwrap_or_else(|_| payload.to_string());
        let text = truncate_text(&text, MAX_LEGACY_TEXT_BYTES);
        json!({
            "content": [
                {
                    "type": "text",
                    "text": text
                }
            ],
            "isError": true
        })
    }
}

fn structured_error_payload(
    code: &str,
    stage: &str,
    message: &str,
    hint: &str,
    diagnostics: &[StructuredDiagnostic],
) -> Value {
    json!({
        "code": code,
        "stage": stage,
        "message": message,
        "hint": hint,
        "diagnostics": diagnostics
    })
}

fn truncate_text(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let marker = "\n...[truncated]";
    let keep = max_bytes.saturating_sub(marker.len());
    let mut boundary = keep.min(text.len());
    while boundary > 0 && !text.is_char_boundary(boundary) {
        boundary -= 1;
    }
    let mut out = text[..boundary].to_owned();
    if out.len() + marker.len() <= max_bytes {
        out.push_str(marker);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn request(value: Value) -> Option<Value> {
        handle_line(&value.to_string())
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let id = COUNTER.fetch_add(1, Ordering::SeqCst);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("sunrise-mcp-{tag}-{pid}-{id}"));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path)
                .unwrap_or_else(|err| panic!("failed to create temp dir: {err}"));
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_java_plugin(root: &Path) {
        let resources = root.join("src/main/resources");
        fs::create_dir_all(&resources)
            .unwrap_or_else(|err| panic!("failed to create java resources: {err}"));
        fs::write(
            resources.join("plugin.yml"),
            "name: DemoPlugin\n\
             version: 1.0.0\n\
             main: com.example.Main\n\
             commands:\n\
             \x20 hello:\n\
             \x20   description: Greet a player\n",
        )
        .unwrap_or_else(|err| panic!("failed to write plugin.yml: {err}"));
        let java = root.join("src/main/java/com/example");
        fs::create_dir_all(&java)
            .unwrap_or_else(|err| panic!("failed to create java source dir: {err}"));
        fs::write(
            java.join("Main.java"),
            "package com.example;\n\
             \n\
             import org.bukkit.event.EventHandler;\n\
             import org.bukkit.event.Listener;\n\
             import org.bukkit.event.player.PlayerJoinEvent;\n\
             \n\
             public class Main implements Listener {\n\
             \x20   @EventHandler\n\
             \x20   public void onJoin(PlayerJoinEvent event) {\n\
             \x20   }\n\
             }\n",
        )
        .unwrap_or_else(|err| panic!("failed to write Main.java: {err}"));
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
    fn tools_list_exposes_all_twelve_tools_with_schemas_annotations_and_output_schemas() {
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
        assert_eq!(tools.len(), ToolName::ALL.len());
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        for spec in tool_specs() {
            assert!(
                names.contains(&spec.tool_name),
                "missing tool {}",
                spec.tool_name
            );
        }
        for tool in &tools {
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            assert!(tool["inputSchema"]["properties"].is_object());
            assert!(tool["description"].as_str().is_some());
            assert_eq!(tool["outputSchema"]["type"], "object");
            assert!(
                tool["outputSchema"]["properties"]
                    .get("_truncation")
                    .is_some()
            );
            assert!(tool["annotations"]["readOnlyHint"].is_boolean());
            assert!(tool["annotations"]["destructiveHint"].is_boolean());
            assert!(tool["annotations"]["idempotentHint"].is_boolean());
        }
        let doctor_tool = tools
            .iter()
            .find(|tool| tool["name"] == "doctor_plugin")
            .cloned()
            .unwrap_or_else(|| panic!("doctor_plugin tool must exist"));
        assert!(doctor_tool["inputSchema"]["properties"]["path"].is_object());
        assert_eq!(doctor_tool["inputSchema"]["required"], json!([]));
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
        assert!(scaffold_properties["java_dir"].is_object());
        assert!(scaffold_properties["audit_report"].is_object());
        assert!(scaffold_tool["inputSchema"]["anyOf"].is_array());
        let port_tool = tools
            .iter()
            .find(|tool| tool["name"] == "port_java_to_scaffold")
            .cloned()
            .unwrap_or_else(|| panic!("port_java_to_scaffold tool must exist"));
        let port_properties = &port_tool["inputSchema"]["properties"];
        for key in [
            "java_dir",
            "audit_report",
            "name",
            "out_dir",
            "capabilities",
            "variant",
        ] {
            assert!(port_properties[key].is_object(), "port missing {key}");
        }
        assert!(port_properties["audit_report"]["oneOf"].is_array());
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
        assert_eq!(compat_tool["inputSchema"]["required"], json!([]));
        assert_eq!(compat_tool["inputSchema"]["additionalProperties"], false);
        let audit_tool = tools
            .iter()
            .find(|tool| tool["name"] == "audit_java_plugin")
            .cloned()
            .unwrap_or_else(|| panic!("audit_java_plugin tool must exist"));
        assert!(audit_tool["inputSchema"]["properties"]["path"].is_object());
        assert_eq!(audit_tool["inputSchema"]["required"], json!(["path"]));
        assert_eq!(audit_tool["inputSchema"]["additionalProperties"], false);
        let bench_tool = tools
            .iter()
            .find(|tool| tool["name"] == "bench_plugin")
            .cloned()
            .unwrap_or_else(|| panic!("bench_plugin tool must exist"));
        let bench_properties = &bench_tool["inputSchema"]["properties"];
        for key in [
            "path",
            "ticks",
            "events_per_tick",
            "slo_p99_ms",
            "slo_max_ms",
            "release",
        ] {
            assert!(bench_properties[key].is_object(), "bench missing {key}");
        }
        assert_eq!(bench_tool["inputSchema"]["required"], json!(["path"]));
        assert_eq!(bench_tool["inputSchema"]["additionalProperties"], false);
        let slices_tool = tools
            .iter()
            .find(|tool| tool["name"] == "extract_port_slices")
            .cloned()
            .unwrap_or_else(|| panic!("extract_port_slices tool must exist"));
        assert!(slices_tool["inputSchema"]["properties"]["java_dir"].is_object());
        assert!(slices_tool["inputSchema"]["properties"]["out_dir"].is_object());
        assert_eq!(slices_tool["inputSchema"]["required"], json!(["java_dir"]));
        assert_eq!(slices_tool["inputSchema"]["additionalProperties"], false);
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
        let mut modern = McpServer::new();
        let response = modern
            .handle_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 7,
                    "method": "tools/call",
                    "params": {
                        "name": "lookup_capability",
                        "arguments": {"capability": "batch"}
                    }
                })
                .to_string(),
            )
            .unwrap_or_else(|| panic!("tools/call must respond"));
        assert_eq!(response["id"], 7);
        assert_eq!(response["result"]["isError"], false);
        let capability = response["result"]["structuredContent"].clone();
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
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains("lookup_capability"));
        assert!(text.contains("id: batch"));
        assert!(text.len() <= MAX_SUMMARY_BYTES);
        assert!(!text.contains("\"snippet\""));
        assert!(serde_json::from_str::<Value>(text).is_err());
    }

    #[test]
    fn legacy_protocol_returns_bounded_json_text_without_structured_content() {
        let mut legacy = McpServer::new();
        legacy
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
        let response = legacy
            .handle_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "lookup_capability",
                        "arguments": {"capability": "batch"}
                    }
                })
                .to_string(),
            )
            .unwrap_or_else(|| panic!("tools/call must respond"));
        assert!(response["result"].get("structuredContent").is_none());
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.len() <= MAX_LEGACY_TEXT_BYTES);
        let capability: Value =
            serde_json::from_str(text).unwrap_or_else(|err| panic!("invalid tool text: {err}"));
        assert_eq!(capability["id"], "batch");
        assert_eq!(capability["host_trait"], "BatchHost");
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
        let value = response["result"]["structuredContent"].clone();
        let listed = value["capabilities"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(listed.len(), 18);
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains("capabilities: 18 item(s)"));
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
            ("bench_plugin", json!({"path": "/tmp/demo", "extra": true})),
            (
                "extract_port_slices",
                json!({"java_dir": "/tmp/demo", "extra": true}),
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
        assert_eq!(rows.len(), 18);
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
        assert_eq!(prompts.len(), 4);
        let names: Vec<&str> = prompts
            .iter()
            .filter_map(|prompt| prompt["name"].as_str())
            .collect();
        for expected in [
            "build-plugin",
            "port-java-plugin",
            "fix-diagnostics",
            "port-business-logic",
        ] {
            assert!(names.contains(&expected), "missing prompt {expected}");
        }
        let business = prompts
            .iter()
            .find(|prompt| prompt["name"] == "port-business-logic")
            .cloned()
            .unwrap_or_else(|| panic!("port-business-logic prompt missing"));
        let business_args = business["arguments"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let business_arg_names: Vec<&str> = business_args
            .iter()
            .filter_map(|argument| argument["name"].as_str())
            .collect();
        assert!(business_arg_names.contains(&"java_dir"));
        assert!(business_arg_names.contains(&"plugin_dir"));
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
        for tool in ["verify_plugin", "audit_java_plugin", "extract_port_slices"] {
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
        let rows = response["result"]["structuredContent"]["matrix"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(rows.len(), 18);
        for row in &rows {
            let id = row["id"].as_str().unwrap_or_default();
            if matches!(
                id,
                "crash_safe_persistence"
                    | "world_uuid_guard"
                    | "async_off_tick_planning"
                    | "dedicated_sqlite_wal_conn"
                    | "chunked_purge"
            ) {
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
            "port_java_to_scaffold",
            "audit_java_plugin",
            "check_plugin",
            "sim_plugin",
            "verify_plugin",
            "pack_smod",
        ] {
            assert!(text.contains(tool), "missing {tool} in prompt");
        }
        assert!(text.find("port_java_to_scaffold") < text.find("check_plugin"));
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
    fn prompts_get_port_business_logic_returns_slice_workflow() {
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 80,
            "method": "prompts/get",
            "params": {
                "name": "port-business-logic",
                "arguments": {
                    "java_dir": "/tmp/JavaPlugin",
                    "plugin_dir": "/tmp/ported"
                }
            }
        }))
        .unwrap_or_else(|| panic!("prompts/get must respond"));
        let text = response["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains("/tmp/JavaPlugin"));
        assert!(text.contains("/tmp/ported"));
        for tool in [
            "extract_port_slices",
            "sim_plugin",
            "bench_plugin",
            "verify_plugin",
        ] {
            assert!(text.contains(tool), "missing {tool} in prompt");
        }
        assert!(text.contains("20 TPS"));
        assert!(text.contains("oracle"));
        assert!(text.find("extract_port_slices") < text.find("sim_plugin"));
        assert!(text.find("sim_plugin") < text.find("bench_plugin"));
        assert!(text.find("bench_plugin") < text.find("verify_plugin"));

        let unknown = request(json!({
            "jsonrpc": "2.0",
            "id": 81,
            "method": "prompts/get",
            "params": {
                "name": "port-business-logic",
                "arguments": {"java_dir": "/tmp/JavaPlugin", "extra": true}
            }
        }))
        .unwrap_or_else(|| panic!("prompts/get must respond"));
        assert_eq!(unknown["error"]["code"], -32602);
    }

    #[test]
    fn tools_call_extract_port_slices_returns_slices_and_writes_files() {
        let temp = TempDir::new("slices");
        let java_dir = temp.path().join("java-plugin");
        write_java_plugin(&java_dir);
        let out_dir = temp.path().join("slices-out");
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 82,
            "method": "tools/call",
            "params": {
                "name": "extract_port_slices",
                "arguments": {
                    "java_dir": java_dir.to_string_lossy(),
                    "out_dir": out_dir.to_string_lossy()
                }
            }
        }))
        .unwrap_or_else(|| panic!("extract_port_slices response"));
        assert_eq!(response["result"]["isError"], false, "{response}");
        let structured = &response["result"]["structuredContent"];
        let total = structured["total_slices"].as_u64().unwrap_or(0);
        assert!(total >= 1, "expected slices: {response}");
        let slices = structured["slices"].as_array().cloned().unwrap_or_default();
        assert!(!slices.is_empty());
        assert!(out_dir.join("port-slices.json").is_file());
        assert!(out_dir.join("PORT_SLICES.md").is_file());
        let written = structured["written_files"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(written.len() >= 3);

        let missing = request(json!({
            "jsonrpc": "2.0",
            "id": 83,
            "method": "tools/call",
            "params": {
                "name": "extract_port_slices",
                "arguments": {"java_dir": "/definitely/missing"}
            }
        }))
        .unwrap_or_else(|| panic!("extract_port_slices error response"));
        assert_eq!(missing["result"]["isError"], true);
    }

    #[test]
    fn tools_call_bench_plugin_validates_options_and_reports_errors() {
        for arguments in [
            json!({}),
            json!({"path": "/definitely/missing", "ticks": 0}),
            json!({"path": "/definitely/missing", "events_per_tick": 0}),
            json!({"path": "/definitely/missing", "slo_p99_ms": 0}),
            json!({"path": "/definitely/missing", "slo_max_ms": -1}),
            json!({"path": "/definitely/missing", "ticks": "many"}),
        ] {
            let response = request(json!({
                "jsonrpc": "2.0",
                "id": 84,
                "method": "tools/call",
                "params": {
                    "name": "bench_plugin",
                    "arguments": arguments
                }
            }))
            .unwrap_or_else(|| panic!("invalid params response"));
            assert_eq!(response["error"]["code"], -32602, "{response}");
        }

        let missing_dir = request(json!({
            "jsonrpc": "2.0",
            "id": 85,
            "method": "tools/call",
            "params": {
                "name": "bench_plugin",
                "arguments": {"path": "/definitely/missing"}
            }
        }))
        .unwrap_or_else(|| panic!("bench_plugin error response"));
        assert_eq!(missing_dir["result"]["isError"], true);
        assert_eq!(
            missing_dir["result"]["structuredContent"]["stage"],
            "bench_plugin"
        );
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
        assert_eq!(structured["diagnostics"], json!([]));
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains("sim_plugin"));
        assert!(text.contains("does not exist"));
        assert!(text.len() <= MAX_SUMMARY_BYTES);
        assert!(!text.contains("\"diagnostics\""));
    }

    #[test]
    fn legacy_protocol_errors_return_bounded_json_without_structured_content() {
        let mut legacy = McpServer::new();
        legacy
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
        let response = legacy
            .handle_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "sim_plugin",
                        "arguments": {"path": "/definitely/missing"}
                    }
                })
                .to_string(),
            )
            .unwrap_or_else(|| panic!("execution error response"));
        assert_eq!(response["result"]["isError"], true);
        assert!(response["result"].get("structuredContent").is_none());
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        let parsed: Value =
            serde_json::from_str(text).unwrap_or_else(|err| panic!("invalid error JSON: {err}"));
        assert_eq!(parsed["code"], "execution_failed");
        assert_eq!(parsed["stage"], "sim_plugin");
        assert_eq!(parsed["diagnostics"], json!([]));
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
    fn modern_tool_success_uses_bounded_structured_content_and_concise_summary() {
        let big = "x".repeat(MAX_STRUCTURED_BYTES * 2);
        let value = json!({
            "ok": true,
            "stdout": big,
            "checks": [{"name": "api_version", "passed": true, "detail": "ok"}],
            "errors": []
        });
        let result = tool_success("check_plugin", value, true);
        assert_eq!(result["isError"], false);
        let structured = &result["structuredContent"];
        assert_eq!(structured["_truncation"]["truncated"], true);
        assert_eq!(structured["ok"], true);
        assert_eq!(structured["checks"][0]["name"], "api_version");
        assert_eq!(structured["errors"], json!([]));
        assert!(
            serde_json::to_string(structured).unwrap_or_default().len() <= MAX_STRUCTURED_BYTES
        );
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        assert!(text.len() <= MAX_SUMMARY_BYTES);
        assert!(text.contains("truncated"));
        assert!(!text.contains(&"x".repeat(100)));
        assert!(!text.contains("\"stdout\""));
        assert!(!text.contains("\"structuredContent\""));
    }

    #[test]
    fn legacy_tool_success_bounds_json_text_without_structured_content() {
        let big = "y".repeat(MAX_LEGACY_TEXT_BYTES * 2);
        let big_len = big.len();
        let result = tool_success("check_plugin", json!({"ok": true, "stdout": big}), false);
        assert!(result.get("structuredContent").is_none());
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        assert!(text.len() <= MAX_LEGACY_TEXT_BYTES);
        let parsed: Value =
            serde_json::from_str(text).unwrap_or_else(|err| panic!("invalid bounded JSON: {err}"));
        assert_eq!(parsed["_truncation"]["truncated"], true);
        let stdout = parsed["stdout"].as_str().unwrap_or_default();
        assert!(stdout.len() < big_len);
        assert!(stdout.contains("truncated"));
    }

    #[test]
    fn port_java_to_scaffold_accepts_java_dir_and_inline_audit_report() {
        let temp = TempDir::new("port");
        let java_dir = temp.path().join("java-plugin");
        write_java_plugin(&java_dir);

        let out_java_dir = temp.path().join("from-java-dir");
        let response = request(json!({
            "jsonrpc": "2.0",
            "id": 50,
            "method": "tools/call",
            "params": {
                "name": "port_java_to_scaffold",
                "arguments": {
                    "java_dir": java_dir.to_string_lossy(),
                    "out_dir": out_java_dir.to_string_lossy(),
                    "name": "PortedPlugin"
                }
            }
        }))
        .unwrap_or_else(|| panic!("port response"));
        assert_eq!(response["result"]["isError"], false, "{response}");
        assert_eq!(
            response["result"]["structuredContent"]["name"],
            "PortedPlugin"
        );
        assert_eq!(
            response["result"]["structuredContent"]["variant"],
            "standard"
        );
        assert!(out_java_dir.join("src/lib.rs").is_file());

        let report = java_audit::audit_java_plugin(&java_dir)
            .unwrap_or_else(|err| panic!("audit failed: {err}"));
        let report_value =
            serde_json::to_value(&report).unwrap_or_else(|err| panic!("serialize: {err}"));

        let out_object = temp.path().join("from-object");
        let object_response = request(json!({
            "jsonrpc": "2.0",
            "id": 51,
            "method": "tools/call",
            "params": {
                "name": "port_java_to_scaffold",
                "arguments": {
                    "audit_report": report_value.clone(),
                    "out_dir": out_object.to_string_lossy()
                }
            }
        }))
        .unwrap_or_else(|| panic!("port object response"));
        assert_eq!(
            object_response["result"]["isError"], false,
            "{object_response}"
        );
        assert_eq!(
            object_response["result"]["structuredContent"]["name"],
            "DemoPlugin"
        );

        let out_string = temp.path().join("from-string");
        let string_response = request(json!({
            "jsonrpc": "2.0",
            "id": 52,
            "method": "tools/call",
            "params": {
                "name": "port_java_to_scaffold",
                "arguments": {
                    "audit_report": serde_json::to_string(&report).unwrap_or_default(),
                    "out_dir": out_string.to_string_lossy(),
                    "variant": "minimal"
                }
            }
        }))
        .unwrap_or_else(|| panic!("port string response"));
        assert_eq!(string_response["result"]["isError"], false);
        assert_eq!(
            string_response["result"]["structuredContent"]["variant"],
            "minimal"
        );

        let out_scaffold = temp.path().join("scaffold-inline");
        let scaffold_response = request(json!({
            "jsonrpc": "2.0",
            "id": 53,
            "method": "tools/call",
            "params": {
                "name": "scaffold_plugin",
                "arguments": {
                    "audit_report": report_value.clone(),
                    "out": out_scaffold.to_string_lossy(),
                    "name": "InlineScaffold"
                }
            }
        }))
        .unwrap_or_else(|| panic!("scaffold inline response"));
        assert_eq!(scaffold_response["result"]["isError"], false);
        assert_eq!(
            scaffold_response["result"]["structuredContent"]["name"],
            "InlineScaffold"
        );

        let out_scaffold_java = temp.path().join("scaffold-java");
        let scaffold_java_response = request(json!({
            "jsonrpc": "2.0",
            "id": 54,
            "method": "tools/call",
            "params": {
                "name": "scaffold_plugin",
                "arguments": {
                    "java_dir": java_dir.to_string_lossy(),
                    "out": out_scaffold_java.to_string_lossy()
                }
            }
        }))
        .unwrap_or_else(|| panic!("scaffold java response"));
        assert_eq!(scaffold_java_response["result"]["isError"], false);
        assert_eq!(
            scaffold_java_response["result"]["structuredContent"]["name"],
            "DemoPlugin"
        );

        let missing_source = request(json!({
            "jsonrpc": "2.0",
            "id": 55,
            "method": "tools/call",
            "params": {"name": "port_java_to_scaffold", "arguments": {}}
        }))
        .unwrap_or_else(|| panic!("missing source response"));
        assert_eq!(missing_source["error"]["code"], -32602);

        let both_sources = request(json!({
            "jsonrpc": "2.0",
            "id": 56,
            "method": "tools/call",
            "params": {
                "name": "port_java_to_scaffold",
                "arguments": {
                    "java_dir": java_dir.to_string_lossy(),
                    "audit_report": {}
                }
            }
        }))
        .unwrap_or_else(|| panic!("both sources response"));
        assert_eq!(both_sources["error"]["code"], -32602);
    }

    #[test]
    fn tools_call_covers_doctor_check_pack_verify_and_audit_dispatch() {
        let doctor_response = request(json!({
            "jsonrpc": "2.0",
            "id": 60,
            "method": "tools/call",
            "params": {"name": "doctor_plugin", "arguments": {}}
        }))
        .unwrap_or_else(|| panic!("doctor response"));
        assert_eq!(doctor_response["result"]["isError"], false);
        assert!(doctor_response["result"]["structuredContent"]["checks"].is_array());

        for (id, tool, arguments) in [
            (61, "check_plugin", json!({"path": "/definitely/missing"})),
            (
                62,
                "pack_smod",
                json!({"plugin_dir": "/definitely/missing", "out": "/tmp/never.smod"}),
            ),
            (63, "verify_plugin", json!({"path": "/definitely/missing"})),
        ] {
            let response = request(json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {"name": tool, "arguments": arguments}
            }))
            .unwrap_or_else(|| panic!("{tool} response"));
            assert_eq!(response["result"]["isError"], true, "tool {tool}");
            assert_eq!(
                response["result"]["structuredContent"]["stage"], tool,
                "tool {tool}"
            );
            assert_eq!(
                response["result"]["structuredContent"]["diagnostics"],
                json!([]),
                "tool {tool}"
            );
        }

        let temp = TempDir::new("audit");
        let java_dir = temp.path().join("java-plugin");
        write_java_plugin(&java_dir);
        let audit_response = request(json!({
            "jsonrpc": "2.0",
            "id": 64,
            "method": "tools/call",
            "params": {
                "name": "audit_java_plugin",
                "arguments": {"path": java_dir.to_string_lossy()}
            }
        }))
        .unwrap_or_else(|| panic!("audit response"));
        assert_eq!(audit_response["result"]["isError"], false);
        assert_eq!(
            audit_response["result"]["structuredContent"]["plugin_name"],
            "DemoPlugin"
        );
    }

    #[test]
    fn tools_call_rejects_unknown_tool_and_mutually_exclusive_scaffold_sources() {
        let unknown = request(json!({
            "jsonrpc": "2.0",
            "id": 70,
            "method": "tools/call",
            "params": {"name": "not_a_tool", "arguments": {}}
        }))
        .unwrap_or_else(|| panic!("unknown tool response"));
        assert_eq!(unknown["error"]["code"], -32602);

        let conflict = request(json!({
            "jsonrpc": "2.0",
            "id": 71,
            "method": "tools/call",
            "params": {
                "name": "scaffold_plugin",
                "arguments": {
                    "name": "demo",
                    "from_audit": "/tmp/a.json",
                    "java_dir": "/tmp/java"
                }
            }
        }))
        .unwrap_or_else(|| panic!("conflict response"));
        assert_eq!(conflict["error"]["code"], -32602);
    }
}
