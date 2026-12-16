#![forbid(unsafe_code)]

use serde::Serialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolName {
    ScaffoldPlugin,
    PortJavaToScaffold,
    LookupCapability,
    CheckPlugin,
    PackSmod,
    SimPlugin,
    DoctorPlugin,
    VerifyPlugin,
    AuditJavaPlugin,
    CompatMatrix,
    BenchPlugin,
    ExtractPortSlices,
}

impl ToolName {
    pub const ALL: [Self; 12] = [
        Self::ScaffoldPlugin,
        Self::PortJavaToScaffold,
        Self::LookupCapability,
        Self::CheckPlugin,
        Self::PackSmod,
        Self::SimPlugin,
        Self::DoctorPlugin,
        Self::VerifyPlugin,
        Self::AuditJavaPlugin,
        Self::CompatMatrix,
        Self::BenchPlugin,
        Self::ExtractPortSlices,
    ];

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.as_str() == name)
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ScaffoldPlugin => "scaffold_plugin",
            Self::PortJavaToScaffold => "port_java_to_scaffold",
            Self::LookupCapability => "lookup_capability",
            Self::CheckPlugin => "check_plugin",
            Self::PackSmod => "pack_smod",
            Self::SimPlugin => "sim_plugin",
            Self::DoctorPlugin => "doctor_plugin",
            Self::VerifyPlugin => "verify_plugin",
            Self::AuditJavaPlugin => "audit_java_plugin",
            Self::CompatMatrix => "compat_matrix",
            Self::BenchPlugin => "bench_plugin",
            Self::ExtractPortSlices => "extract_port_slices",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
}

impl ToolAnnotations {
    const fn read_only() -> Self {
        Self {
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
        }
    }

    const fn write() -> Self {
        Self {
            read_only_hint: false,
            destructive_hint: false,
            idempotent_hint: false,
        }
    }

    const fn destructive() -> Self {
        Self {
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToolSpec {
    #[cfg_attr(not(test), allow(dead_code))]
    pub name: ToolName,
    pub tool_name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub output_schema: Value,
    pub annotations: ToolAnnotations,
}

pub fn tool_specs() -> Vec<ToolSpec> {
    vec![
        scaffold_plugin_spec(),
        port_java_to_scaffold_spec(),
        lookup_capability_spec(),
        check_plugin_spec(),
        pack_smod_spec(),
        sim_plugin_spec(),
        doctor_plugin_spec(),
        verify_plugin_spec(),
        audit_java_plugin_spec(),
        compat_matrix_spec(),
        bench_plugin_spec(),
        extract_port_slices_spec(),
    ]
}

fn scaffold_plugin_spec() -> ToolSpec {
    let capability_ids = crate::capabilities::host_ids();
    let input_schema = json!({
        "type": "object",
        "properties": {
            "name": {
                "type": "string",
                "description": "Plugin/crate name using ASCII letters, digits, '-' or '_' (for example my-plugin). Optional when from_audit, java_dir, or audit_report derives it."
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
                "description": "Scaffold template variant (defaults to standard; storage adds crash-safe atomic persistence)."
            },
            "from_audit": {
                "type": "string",
                "description": "Path to a Java audit JSON report; derives the plugin name, capabilities, and default variant from the audit."
            },
            "java_dir": {
                "type": "string",
                "description": "Path to a Java plugin directory to audit inline and derive the plugin name, capabilities, and variant from."
            },
            "audit_report": {
                "description": "Inline audit-java report as a JSON object, or as a JSON string/path to an audit report.",
                "oneOf": [
                    { "type": "object" },
                    { "type": "string" }
                ]
            }
        },
        "required": [],
        "anyOf": [
            { "required": ["name"] },
            { "required": ["from_audit"] },
            { "required": ["java_dir"] },
            { "required": ["audit_report"] }
        ],
        "additionalProperties": false
    });
    ToolSpec {
        name: ToolName::ScaffoldPlugin,
        tool_name: ToolName::ScaffoldPlugin.as_str(),
        description: "Create a standalone Sunrise SDK 8.1.2 plugin crate from the minimal, standard, or storage template with selected optional host capability owner tokens wired into lifecycle hooks. Generates launcher-ready Cargo.toml (SDK v8.1.2 git pin, rust-version 1.88, cdylib crate-type), sunrise-mod.toml, sim.toml, LICENSE (MIT), and a clean-room README notice: an independent Rust implementation with zero upstream Java code. Optionally derives name, capabilities, and variant from an audit-java JSON report via from_audit, java_dir, or inline audit_report; name is optional when an audit source is provided.",
        input_schema,
        output_schema: scaffold_output_schema(),
        annotations: ToolAnnotations::write(),
    }
}

fn port_java_to_scaffold_spec() -> ToolSpec {
    let capability_ids = crate::capabilities::host_ids();
    let input_schema = json!({
        "type": "object",
        "properties": {
            "java_dir": {
                "type": "string",
                "description": "Path to a Java plugin directory to audit and port into a clean-room Rust scaffold."
            },
            "audit_report": {
                "description": "Inline audit-java report as a JSON object, or as a JSON string/path to an audit report, used instead of java_dir.",
                "oneOf": [
                    { "type": "object" },
                    { "type": "string" }
                ]
            },
            "name": {
                "type": "string",
                "description": "Optional override for the plugin/crate name derived from the Java audit."
            },
            "out_dir": {
                "type": "string",
                "description": "Exact output directory for the generated crate (defaults to ./<name>). Must be absent or empty."
            },
            "capabilities": {
                "type": "array",
                "items": {
                    "type": "string",
                    "enum": capability_ids
                },
                "description": "Optional override for the host capability ids wired into the scaffold (recipes are lookup-only)."
            },
            "variant": {
                "type": "string",
                "enum": ["minimal", "standard", "storage"],
                "description": "Optional scaffold template variant override (defaults to the audit recommendation, then standard)."
            }
        },
        "required": [],
        "anyOf": [
            { "required": ["java_dir"] },
            { "required": ["audit_report"] }
        ],
        "additionalProperties": false
    });
    ToolSpec {
        name: ToolName::PortJavaToScaffold,
        tool_name: ToolName::PortJavaToScaffold.as_str(),
        description: "Port a Java Bukkit/Paper/Folia plugin to a clean-room Sunrise SDK 8.1.2 Rust scaffold by combining audit-java analysis with inline scaffolding. Accepts java_dir to audit on the fly or an inline audit_report JSON object/string (optionally overriding name, out_dir, capabilities, and variant). Enforces the clean-room policy (independent Rust implementation; never copy, translate, link, or depend on upstream Java or Bukkit/Paper/CraftBukkit classes), LICENSE generation, NMS/CraftBukkit blockers as unsupported, AST/static lifecycle and safety rules, and launcher-readiness checks (SDK v8.1.2 git pin without path, rust-version 1.88, cdylib crate-type, manifest side/api/native, lockfile).",
        input_schema,
        output_schema: scaffold_output_schema(),
        annotations: ToolAnnotations::write(),
    }
}

fn lookup_capability_spec() -> ToolSpec {
    let output_schema = output_schema(
        json!({
            "query": { "type": "string" },
            "matches": { "type": "array", "items": capability_schema() },
            "capabilities": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "title": { "type": "string" },
                        "description": { "type": "string" },
                        "api_stability": { "type": "string" },
                        "host_trait": { "type": "string" },
                        "server_accessor": { "type": "string" },
                        "owner_method": { "type": "string" }
                    },
                    "required": ["id", "title", "description", "api_stability", "host_trait", "server_accessor", "owner_method"]
                }
            },
            "id": { "type": "string" },
            "title": { "type": "string" },
            "description": { "type": "string" },
            "api_stability": { "type": "string" },
            "host_trait": { "type": "string" },
            "trait_path": { "type": "string" },
            "server_accessor": { "type": "string" },
            "owner_type": { "type": "string" },
            "owner_path": { "type": "string" },
            "owner_method": { "type": "string" },
            "cleanup_on_disable": { "type": "string" },
            "snippet": { "type": "string" },
            "bridge_status": { "type": "string" }
        }),
        &[],
    );
    ToolSpec {
        name: ToolName::LookupCapability,
        tool_name: ToolName::LookupCapability.as_str(),
        description: "Return exact SDK 8.1.2 metadata for one host capability or production recipe: host trait, trait path, ServerContext accessor, PluginContext owner type/method, on_disable cleanup contract, bridge status, and a snippet. Supports list (\"list\" or omitted) for all 11 host capabilities and 7 production recipes (multitick_scheduler, crash_safe_persistence, world_uuid_guard, async_off_tick_planning, tick_budget_slicing, dedicated_sqlite_wal_conn, chunked_purge), or case-insensitive keyword search.",
        input_schema: json!({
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
            "required": [],
            "additionalProperties": false
        }),
        output_schema,
        annotations: ToolAnnotations::read_only(),
    }
}

fn check_plugin_spec() -> ToolSpec {
    ToolSpec {
        name: ToolName::CheckPlugin,
        tool_name: ToolName::CheckPlugin.as_str(),
        description: "Statically inspect a Sunrise SDK 8.1.2 plugin crate with AST-aware Rust source rules and launcher-readiness checks: require ApiVersion::new(8, 0), Plugin::on_disable cleanup, #![forbid(unsafe_code)] / no unsafe, Folia run_at_fixed_rate cancellation in on_disable, Cargo.toml cdylib crate-type, SDK v8.1.2 git tag dependency (never path), rust-version >= 1.88, Cargo.lock, valid sunrise-mod.toml side/api/native table, a LICENSE file (LICENSE, LICENSE.md, LICENSE-MIT, or LICENSE-APACHE), clean-room README wording, warn on blocking sleep/filesystem/network calls in tick or lifecycle code and unwrap/expect/panic in lifecycle code, and enforce perf AST rules that flag mutex/rwlock lock acquisition inside loops in lifecycle handlers and database opens inside hot tick/handler scopes. Optionally run cargo test and cargo clippy --all-targets -- -D warnings.",
        input_schema: json!({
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
        }),
        output_schema: check_report_schema(),
        annotations: ToolAnnotations::read_only(),
    }
}

fn pack_smod_spec() -> ToolSpec {
    ToolSpec {
        name: ToolName::PackSmod,
        tool_name: ToolName::PackSmod.as_str(),
        description: "Validate sunrise-mod.toml, LICENSE, Cargo.lock, and all launcher-readiness checks, run cargo build --lib (optionally --release and --locked), locate the compiled cdylib, and write a .smod zip archive containing the manifest, Cargo.toml, Cargo.lock, LICENSE, src/**, and the cdylib artifact.",
        input_schema: json!({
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
        }),
        output_schema: pack_result_schema(),
        annotations: ToolAnnotations::destructive(),
    }
}

fn sim_plugin_spec() -> ToolSpec {
    ToolSpec {
        name: ToolName::SimPlugin,
        tool_name: ToolName::SimPlugin.as_str(),
        description: "Sim v3: boot a plugin in a temporary in-process harness, run scripted inline actions or a declarative .sim.toml scenario, disable it cleanly, and return a JSON summary. Supported inline actions (semicolon-separated): join <player>, cmd <player> <command>, console_cmd <command>, op <player>, perm <player> <permission>, tp <player> <x> <y> <z> [world], place <player> <x> <y> <z> <material> [world], break <player> <x> <y> <z> [world], assert_block <x> <y> <z> <material> [world], tick <count>, reload, crash_restart, assert_msg <substring>, assert_no_msg <substring>, quit <player>. Supports --host live (default) or bridge-strict to expose bridge parity gaps; scenarios support plugin_type, actions, host, and timeout_secs.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the plugin crate directory."
                },
                "scenario": {
                    "type": "string",
                    "description": "Path to a .sim.toml scenario file to run instead of scripted actions (supports plugin_type, actions, host, timeout_secs)."
                },
                "plugin_type": {
                    "type": "string",
                    "description": "Plugin struct name (for example FooPlugin); auto-detected from src/lib.rs when omitted."
                },
                "actions": {
                    "type": "string",
                    "description": "Semicolon-separated Sim v3 action script: join <player>, cmd <player> <command>, console_cmd <command>, op <player>, perm <player> <permission>, tp <player> <x> <y> <z> [world], place <player> <x> <y> <z> <material> [world], break <player> <x> <y> <z> [world], assert_block <x> <y> <z> <material> [world], tick <count>, reload, crash_restart, assert_msg <substring>, assert_no_msg <substring>, quit <player> (default: \"join TestPlayer; tick 5; quit TestPlayer\")."
                },
                "host": {
                    "type": "string",
                    "enum": ["live", "bridge-strict"],
                    "description": "Host mode for the temporary harness (defaults to live; bridge-strict exposes only live host stubs to report bridge gaps)."
                }
            },
            "required": ["path"],
            "additionalProperties": false
        }),
        output_schema: sim_result_schema(),
        annotations: ToolAnnotations::write(),
    }
}

fn doctor_plugin_spec() -> ToolSpec {
    ToolSpec {
        name: ToolName::DoctorPlugin,
        tool_name: ToolName::DoctorPlugin.as_str(),
        description: "Diagnose the local Sunrise SDK toolchain (rustc >= 1.88 and cargo) and workspace environment, optionally inspecting a plugin crate path for launcher readiness: Cargo.toml parse, cdylib crate-type, SDK v8.1.2 git pin, rust-version, manifest side/api/native, LICENSE, Cargo.lock, #![forbid(unsafe_code)], clean-room README wording, tick-thread blocking calls, lifecycle unwrap/expect/panic, and perf AST rules for locks inside lifecycle loops and database opens in hot tick/handler scopes. Returns a JSON report.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Optional path to a plugin crate directory to include in diagnostics."
                }
            },
            "required": [],
            "additionalProperties": false
        }),
        output_schema: doctor_report_schema(),
        annotations: ToolAnnotations::read_only(),
    }
}

fn verify_plugin_spec() -> ToolSpec {
    ToolSpec {
        name: ToolName::VerifyPlugin,
        tool_name: ToolName::VerifyPlugin.as_str(),
        description: "Verify a plugin crate end to end and return a JSON verification report with the checks and final status: runs check_plugin with cargo test and clippy, executes sim.toml when present, packs a temporary .smod, and inspects the archive for manifest, Cargo.toml, Cargo.lock, LICENSE, sources, and cdylib. Accepts a plugin directory or an existing .smod archive path.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the plugin crate directory or an existing .smod archive."
                }
            },
            "required": ["path"],
            "additionalProperties": false
        }),
        output_schema: verify_report_schema(),
        annotations: ToolAnnotations::write(),
    }
}

fn audit_java_plugin_spec() -> ToolSpec {
    ToolSpec {
        name: ToolName::AuditJavaPlugin,
        tool_name: ToolName::AuditJavaPlugin.as_str(),
        description: "Audit a Java Bukkit/Paper/Folia plugin directory and return a JSON report with plugin metadata, commands, permissions, API findings mapped to Sunrise SDK 8.1.2 equivalents, summary counts, unsupported NMS/CraftBukkit blockers, and a phased migration plan. Enforces the clean-room policy: ports are independent Rust implementations and upstream Java code must never be copied, translated, linked, or depended on.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the Java plugin directory."
                }
            },
            "required": ["path"],
            "additionalProperties": false
        }),
        output_schema: java_audit_report_schema(),
        annotations: ToolAnnotations::read_only(),
    }
}

fn compat_matrix_spec() -> ToolSpec {
    ToolSpec {
        name: ToolName::CompatMatrix,
        tool_name: ToolName::CompatMatrix.as_str(),
        description: "Return the truthful compatibility matrix comparing live_server_host support against sunrise-sdk-bridge status for all 11 host capabilities and 7 production recipes.",
        input_schema: json!({
            "type": "object",
            "properties": {},
            "required": [],
            "additionalProperties": false
        }),
        output_schema: output_schema(
            json!({
                "matrix": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "trait_name": { "type": "string" },
                            "live_server_host": { "type": "string" },
                            "sunrise_sdk_bridge": { "type": "string" },
                            "owner_method": { "type": "string" }
                        },
                        "required": ["id", "trait_name", "live_server_host", "sunrise_sdk_bridge", "owner_method"]
                    }
                }
            }),
            &["matrix"],
        ),
        annotations: ToolAnnotations::read_only(),
    }
}

fn bench_plugin_spec() -> ToolSpec {
    ToolSpec {
        name: ToolName::BenchPlugin,
        tool_name: ToolName::BenchPlugin.as_str(),
        description: "Generate and run a temporary 20 TPS in-process benchmark harness for a Sunrise SDK 8.1.2 plugin, dispatch scripted tick events and commands, and return a JSON BenchReport with p50/p95/p99/max MSPT, optional VM high-water memory, dispatch/drop/error counters, and SLO violation details.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the plugin crate directory to benchmark."
                },
                "ticks": {
                    "type": "integer",
                    "minimum": 1,
                    "default": 200,
                    "description": "Number of 20 TPS ticks to simulate (default 200)."
                },
                "events_per_tick": {
                    "type": "integer",
                    "minimum": 1,
                    "default": 16,
                    "description": "Number of synthetic events dispatched per tick (default 16)."
                },
                "slo_p99_ms": {
                    "type": "number",
                    "exclusiveMinimum": 0,
                    "default": 45.0,
                    "description": "MSPT p99 SLO target in milliseconds (default 45.0)."
                },
                "slo_max_ms": {
                    "type": "number",
                    "exclusiveMinimum": 0,
                    "default": 50.0,
                    "description": "MSPT maximum SLO target in milliseconds (default 50.0)."
                },
                "release": {
                    "type": "boolean",
                    "default": false,
                    "description": "Build the temporary harness with cargo --release (default false)."
                }
            },
            "required": ["path"],
            "additionalProperties": false
        }),
        output_schema: bench_report_schema(),
        annotations: ToolAnnotations::write(),
    }
}

fn extract_port_slices_spec() -> ToolSpec {
    ToolSpec {
        name: ToolName::ExtractPortSlices,
        tool_name: ToolName::ExtractPortSlices.as_str(),
        description: "Extract atomic migration slices from a Java Bukkit/Paper/Folia plugin directory: scheduled tasks, commands, and event handlers with source ranges, imports, config keys, SQL tables, permissions, Sunrise SDK targets, dependencies, and target files, plus structured diagnostics. When out_dir is provided, writes port-slices.json, PORT_SLICES.md, and per-slice markdown files.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "java_dir": {
                    "type": "string",
                    "description": "Path to the Java plugin directory to slice."
                },
                "out_dir": {
                    "type": "string",
                    "description": "Optional output directory for port-slices.json, PORT_SLICES.md, and per-slice markdown files."
                }
            },
            "required": ["java_dir"],
            "additionalProperties": false
        }),
        output_schema: port_slice_report_schema(),
        annotations: ToolAnnotations::write(),
    }
}

fn truncation_schema() -> Value {
    json!({
        "type": "object",
        "description": "Present when tool output was truncated to fit transport limits.",
        "properties": {
            "truncated": { "type": "boolean" },
            "limit_bytes": { "type": "integer", "minimum": 0 },
            "original_bytes": { "type": "integer", "minimum": 0 },
            "returned_bytes": { "type": "integer", "minimum": 0 },
            "omitted_bytes": { "type": "integer", "minimum": 0 }
        },
        "additionalProperties": false
    })
}

fn output_schema(properties: Value, required: &[&str]) -> Value {
    let mut props = properties.as_object().cloned().unwrap_or_default();
    props.insert("_truncation".to_owned(), truncation_schema());
    json!({
        "type": "object",
        "properties": Value::Object(props),
        "required": required
    })
}

fn diagnostic_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "level": { "type": "string" },
            "code": { "type": ["string", "null"] },
            "file": { "type": ["string", "null"] },
            "line": { "type": ["integer", "null"] },
            "column": { "type": ["integer", "null"] },
            "message": { "type": "string" },
            "hint": { "type": ["string", "null"] }
        },
        "required": ["level", "message"]
    })
}

fn capability_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "string" },
            "title": { "type": "string" },
            "description": { "type": "string" },
            "api_stability": { "type": "string" },
            "host_trait": { "type": "string" },
            "trait_path": { "type": "string" },
            "server_accessor": { "type": "string" },
            "owner_type": { "type": "string" },
            "owner_path": { "type": "string" },
            "owner_method": { "type": "string" },
            "cleanup_on_disable": { "type": "string" },
            "snippet": { "type": "string" },
            "bridge_status": { "type": "string" }
        },
        "required": ["id", "title", "description", "api_stability", "host_trait", "server_accessor", "owner_method"]
    })
}

fn check_item_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": { "type": "string" },
            "passed": { "type": "boolean" },
            "detail": { "type": "string" }
        },
        "required": ["name", "passed", "detail"]
    })
}

fn command_report_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "command": { "type": "string" },
            "success": { "type": "boolean" },
            "exit_code": { "type": ["integer", "null"] },
            "stdout": { "type": "string" },
            "stderr": { "type": "string" }
        },
        "required": ["command", "success", "exit_code", "stdout", "stderr"]
    })
}

fn check_report_properties() -> Value {
    json!({
        "path": { "type": "string" },
        "ok": { "type": "boolean" },
        "checks": { "type": "array", "items": check_item_schema() },
        "cargo_test": {
            "oneOf": [
                command_report_schema(),
                { "type": "null" }
            ]
        },
        "cargo_clippy": {
            "oneOf": [
                command_report_schema(),
                { "type": "null" }
            ]
        },
        "diagnostics": { "type": "array", "items": diagnostic_schema() }
    })
}

fn check_report_schema() -> Value {
    output_schema(
        check_report_properties(),
        &[
            "path",
            "ok",
            "checks",
            "cargo_test",
            "cargo_clippy",
            "diagnostics",
        ],
    )
}

fn scaffold_output_schema() -> Value {
    output_schema(
        json!({
            "name": { "type": "string" },
            "directory": { "type": "string" },
            "capabilities": { "type": "array", "items": { "type": "string" } },
            "variant": {
                "type": "string",
                "enum": ["minimal", "standard", "storage"]
            },
            "files": { "type": "array", "items": { "type": "string" } },
            "diagnostics": { "type": "array", "items": diagnostic_schema() }
        }),
        &["name", "directory", "capabilities", "variant", "files"],
    )
}

fn pack_factor_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "output": { "type": "string" },
            "plugin_dir": { "type": "string" },
            "manifest": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "version": { "type": "string" },
                    "side": { "type": "string" }
                },
                "required": ["id", "version", "side"]
            },
            "artifact": { "type": "string" },
            "files": { "type": "array", "items": { "type": "string" } }
        },
        "required": ["output", "plugin_dir", "manifest", "artifact", "files"]
    })
}

fn pack_result_schema() -> Value {
    output_schema(
        json!({
            "output": { "type": "string" },
            "plugin_dir": { "type": "string" },
            "manifest": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "version": { "type": "string" },
                    "side": { "type": "string" }
                },
                "required": ["id", "version", "side"]
            },
            "artifact": { "type": "string" },
            "files": { "type": "array", "items": { "type": "string" } }
        }),
        &["output", "plugin_dir", "manifest", "artifact", "files"],
    )
}

fn sim_result_properties() -> Value {
    json!({
        "enabled": { "type": "boolean" },
        "disabled": { "type": "boolean" },
        "actions_executed": { "type": "integer", "minimum": 0 },
        "ticks_advanced": { "type": "integer", "minimum": 0 },
        "command_results": {
            "type": "array",
            "items": {
                "type": "object",
                "properties": {
                    "player": { "type": "string" },
                    "command": { "type": "string" },
                    "ok": { "type": "boolean" },
                    "result": { "type": "string" },
                    "messages": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["player", "command", "ok", "result", "messages"]
            }
        },
        "errors": { "type": "array", "items": { "type": "string" } },
        "bridge_strict_mode": { "type": "boolean" }
    })
}

fn sim_result_schema() -> Value {
    output_schema(
        sim_result_properties(),
        &[
            "enabled",
            "disabled",
            "actions_executed",
            "ticks_advanced",
            "command_results",
            "errors",
            "bridge_strict_mode",
        ],
    )
}

fn doctor_report_schema() -> Value {
    output_schema(
        json!({
            "ok": { "type": "boolean" },
            "checks": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string" },
                        "passed": { "type": "boolean" },
                        "detail": { "type": "string" }
                    },
                    "required": ["name", "passed", "detail"]
                }
            }
        }),
        &["ok", "checks"],
    )
}

fn verify_report_schema() -> Value {
    output_schema(
        json!({
            "path": { "type": "string" },
            "ok": { "type": "boolean" },
            "check": {
                "type": "object",
                "properties": check_report_properties(),
                "required": ["path", "ok", "checks", "cargo_test", "cargo_clippy", "diagnostics"]
            },
            "scenario": {
                "oneOf": [
                    {
                        "type": "object",
                        "properties": sim_result_properties(),
                        "required": [
                            "enabled",
                            "disabled",
                            "actions_executed",
                            "ticks_advanced",
                            "command_results",
                            "errors",
                            "bridge_strict_mode"
                        ]
                    },
                    { "type": "null" }
                ]
            },
            "pack": {
                "oneOf": [
                    pack_factor_schema(),
                    { "type": "null" }
                ]
            },
            "errors": { "type": "array", "items": { "type": "string" } }
        }),
        &["path", "ok", "check", "scenario", "pack", "errors"],
    )
}

fn java_audit_report_schema() -> Value {
    output_schema(
        json!({
            "plugin_name": { "type": ["string", "null"] },
            "main_class": { "type": ["string", "null"] },
            "api_version": { "type": ["string", "null"] },
            "folia_supported": { "type": "boolean" },
            "depend": { "type": "array", "items": { "type": "string" } },
            "softdepend": { "type": "array", "items": { "type": "string" } },
            "libraries": { "type": "array", "items": { "type": "string" } },
            "commands": { "type": "array", "items": { "type": "string" } },
            "permissions": { "type": "array", "items": { "type": "string" } },
            "aliases": { "type": "array", "items": { "type": "string" } },
            "build_system": { "type": ["string", "null"] },
            "submodules": { "type": "array", "items": { "type": "string" } },
            "java_files_scanned": { "type": "integer", "minimum": 0 },
            "findings": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "java_api": { "type": "string" },
                        "sunrise_equivalent": { "type": "string" },
                        "status": { "type": "string" },
                        "occurrences": { "type": "integer", "minimum": 0 },
                        "total_occurrences": { "type": "integer", "minimum": 0 },
                        "locations": { "type": "array", "items": { "type": "string" } },
                        "note": { "type": "string" }
                    },
                    "required": [
                        "java_api",
                        "sunrise_equivalent",
                        "status",
                        "occurrences",
                        "total_occurrences",
                        "locations",
                        "note"
                    ]
                }
            },
            "summary": {
                "type": "object",
                "properties": {
                    "supported": { "type": "integer", "minimum": 0 },
                    "bridge_gap": { "type": "integer", "minimum": 0 },
                    "recipe": { "type": "integer", "minimum": 0 },
                    "unsupported": { "type": "integer", "minimum": 0 }
                },
                "required": ["supported", "bridge_gap", "recipe", "unsupported"]
            },
            "migration_plan": {
                "type": "object",
                "properties": {
                    "complexity": { "type": "string" },
                    "blockers": { "type": "array", "items": { "type": "string" } },
                    "recommended_capabilities": { "type": "array", "items": { "type": "string" } },
                    "phases": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "order": { "type": "integer", "minimum": 0 },
                                "title": { "type": "string" },
                                "description": { "type": "string" },
                                "actions": { "type": "array", "items": { "type": "string" } },
                                "capabilities": { "type": "array", "items": { "type": "string" } }
                            },
                            "required": ["order", "title", "description", "actions", "capabilities"]
                        }
                    }
                },
                "required": ["complexity", "blockers", "recommended_capabilities", "phases"]
            }
        }),
        &[
            "plugin_name",
            "main_class",
            "api_version",
            "folia_supported",
            "depend",
            "softdepend",
            "libraries",
            "commands",
            "permissions",
            "aliases",
            "build_system",
            "submodules",
            "java_files_scanned",
            "findings",
            "summary",
            "migration_plan",
        ],
    )
}

fn bench_report_schema() -> Value {
    output_schema(
        json!({
            "ok": { "type": "boolean" },
            "plugin_dir": { "type": "string" },
            "plugin_name": { "type": "string" },
            "ticks": { "type": "integer", "minimum": 0 },
            "events_per_tick": { "type": "integer", "minimum": 0 },
            "target_tps": { "type": "integer" },
            "cadence_ms": { "type": "number" },
            "release": { "type": "boolean" },
            "mspt_p50_ms": { "type": "number" },
            "mspt_p95_ms": { "type": "number" },
            "mspt_p99_ms": { "type": "number" },
            "mspt_max_ms": { "type": "number" },
            "vm_hwm_mib": { "type": ["number", "null"] },
            "events_dispatched": { "type": "integer", "minimum": 0 },
            "commands_dispatched": { "type": "integer", "minimum": 0 },
            "dropped": { "type": "integer", "minimum": 0 },
            "errors": { "type": "array", "items": { "type": "string" } },
            "slo_p99_ms": { "type": "number" },
            "slo_max_ms": { "type": "number" },
            "slo_violations": { "type": "array", "items": { "type": "string" } }
        }),
        &[
            "ok",
            "plugin_dir",
            "plugin_name",
            "ticks",
            "events_per_tick",
            "target_tps",
            "cadence_ms",
            "release",
            "mspt_p50_ms",
            "mspt_p95_ms",
            "mspt_p99_ms",
            "mspt_max_ms",
            "vm_hwm_mib",
            "events_dispatched",
            "commands_dispatched",
            "dropped",
            "errors",
            "slo_p99_ms",
            "slo_max_ms",
            "slo_violations",
        ],
    )
}

fn port_target_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "java_api": { "type": "string" },
            "sunrise_target": { "type": "string" },
            "capability": { "type": ["string", "null"] },
            "host_trait": { "type": ["string", "null"] },
            "owner_method": { "type": ["string", "null"] }
        },
        "required": ["java_api", "sunrise_target", "capability", "host_trait", "owner_method"]
    })
}

fn port_slice_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "string" },
            "order": { "type": "integer", "minimum": 0 },
            "kind": {
                "type": "string",
                "enum": ["scheduled_task", "command", "event_handler"]
            },
            "name": { "type": "string" },
            "source_file": { "type": "string" },
            "source_class": { "type": ["string", "null"] },
            "method_signature": { "type": ["string", "null"] },
            "body_start_line": { "type": "integer", "minimum": 0 },
            "body_end_line": { "type": "integer", "minimum": 0 },
            "source": { "type": "string" },
            "imports": { "type": "array", "items": { "type": "string" } },
            "config_keys": { "type": "array", "items": { "type": "string" } },
            "sql_tables": { "type": "array", "items": { "type": "string" } },
            "permissions": { "type": "array", "items": { "type": "string" } },
            "sdk_targets": { "type": "array", "items": port_target_schema() },
            "depends_on": { "type": "array", "items": { "type": "string" } },
            "target_file": { "type": "string" }
        },
        "required": [
            "id",
            "order",
            "kind",
            "name",
            "source_file",
            "source_class",
            "method_signature",
            "body_start_line",
            "body_end_line",
            "source",
            "imports",
            "config_keys",
            "sql_tables",
            "permissions",
            "sdk_targets",
            "depends_on",
            "target_file"
        ]
    })
}

fn port_slice_report_schema() -> Value {
    output_schema(
        json!({
            "schema_version": { "type": "integer", "minimum": 0 },
            "plugin_name": { "type": ["string", "null"] },
            "main_class": { "type": ["string", "null"] },
            "java_dir": { "type": "string" },
            "total_slices": { "type": "integer", "minimum": 0 },
            "slices": { "type": "array", "items": port_slice_schema() },
            "diagnostics": { "type": "array", "items": diagnostic_schema() },
            "written_files": { "type": "array", "items": { "type": "string" } }
        }),
        &[
            "schema_version",
            "plugin_name",
            "main_class",
            "java_dir",
            "total_slices",
            "slices",
            "diagnostics",
            "written_files",
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_are_unique_and_parse_roundtrip() {
        let specs = tool_specs();
        assert_eq!(specs.len(), 12);
        let mut names: Vec<&str> = specs.iter().map(|spec| spec.tool_name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 12);
        for spec in &specs {
            assert_eq!(ToolName::parse(spec.tool_name), Some(spec.name));
            assert_eq!(spec.name.as_str(), spec.tool_name);
        }
        assert_eq!(
            ToolName::parse("port_java_to_scaffold"),
            Some(ToolName::PortJavaToScaffold)
        );
        assert_eq!(ToolName::parse("bench_plugin"), Some(ToolName::BenchPlugin));
        assert_eq!(
            ToolName::parse("extract_port_slices"),
            Some(ToolName::ExtractPortSlices)
        );
        assert_eq!(ToolName::parse("unknown_tool"), None);
    }

    #[test]
    fn every_tool_has_schemas_descriptions_and_annotations() {
        for spec in tool_specs() {
            assert!(
                !spec.description.trim().is_empty(),
                "{} needs a description",
                spec.tool_name
            );
            assert_eq!(spec.input_schema["type"], "object");
            assert_eq!(spec.input_schema["additionalProperties"], false);
            assert!(
                spec.input_schema["properties"].is_object(),
                "{} inputSchema needs properties",
                spec.tool_name
            );
            assert_eq!(spec.output_schema["type"], "object");
            assert!(
                spec.output_schema["properties"].is_object(),
                "{} outputSchema needs properties",
                spec.tool_name
            );
            assert!(
                spec.output_schema["properties"]
                    .get("_truncation")
                    .is_some(),
                "{} outputSchema needs _truncation metadata",
                spec.tool_name
            );
            assert!(
                spec.output_schema["required"].is_array(),
                "{} outputSchema needs required fields",
                spec.tool_name
            );
            let annotations =
                serde_json::to_value(spec.annotations).unwrap_or_else(|err| panic!("{err}"));
            assert_eq!(annotations["readOnlyHint"], spec.annotations.read_only_hint);
            assert_eq!(
                annotations["destructiveHint"],
                spec.annotations.destructive_hint
            );
            assert_eq!(
                annotations["idempotentHint"],
                spec.annotations.idempotent_hint
            );
        }
    }

    #[test]
    fn annotations_match_tool_semantics() {
        let specs = tool_specs();
        let by_name = |name: ToolName| {
            specs
                .iter()
                .find(|spec| spec.name == name)
                .unwrap_or_else(|| panic!("missing {}", name.as_str()))
        };
        for read_only in [
            ToolName::LookupCapability,
            ToolName::AuditJavaPlugin,
            ToolName::CompatMatrix,
            ToolName::DoctorPlugin,
            ToolName::CheckPlugin,
        ] {
            let annotations = by_name(read_only).annotations;
            assert!(annotations.read_only_hint);
            assert!(annotations.idempotent_hint);
            assert!(!annotations.destructive_hint);
        }
        assert!(by_name(ToolName::PackSmod).annotations.destructive_hint);
        for write in [ToolName::BenchPlugin, ToolName::ExtractPortSlices] {
            let annotations = by_name(write).annotations;
            assert!(!annotations.read_only_hint);
            assert!(!annotations.destructive_hint);
            assert!(!annotations.idempotent_hint);
        }
    }

    #[test]
    fn bench_and_port_slice_schemas_match_contracts() {
        let specs = tool_specs();
        let by_name = |name: ToolName| {
            specs
                .iter()
                .find(|spec| spec.name == name)
                .unwrap_or_else(|| panic!("missing {}", name.as_str()))
        };
        let bench = by_name(ToolName::BenchPlugin);
        assert_eq!(bench.input_schema["required"], serde_json::json!(["path"]));
        let bench_props = &bench.input_schema["properties"];
        for key in [
            "path",
            "ticks",
            "events_per_tick",
            "slo_p99_ms",
            "slo_max_ms",
            "release",
        ] {
            assert!(bench_props.get(key).is_some(), "bench_plugin missing {key}");
        }
        assert_eq!(bench_props["ticks"]["minimum"], 1);
        assert_eq!(bench_props["ticks"]["default"], 200);
        assert_eq!(bench_props["events_per_tick"]["minimum"], 1);
        assert_eq!(bench_props["events_per_tick"]["default"], 16);
        assert_eq!(bench_props["slo_p99_ms"]["exclusiveMinimum"], 0);
        assert_eq!(bench_props["slo_p99_ms"]["default"], 45.0);
        assert_eq!(bench_props["slo_max_ms"]["exclusiveMinimum"], 0);
        assert_eq!(bench_props["slo_max_ms"]["default"], 50.0);
        assert_eq!(bench_props["release"]["default"], false);
        assert_eq!(
            bench.output_schema["properties"]["vm_hwm_mib"]["type"],
            serde_json::json!(["number", "null"])
        );
        for key in [
            "ok",
            "plugin_dir",
            "plugin_name",
            "ticks",
            "events_per_tick",
            "target_tps",
            "cadence_ms",
            "release",
            "mspt_p50_ms",
            "mspt_p95_ms",
            "mspt_p99_ms",
            "mspt_max_ms",
            "vm_hwm_mib",
            "events_dispatched",
            "commands_dispatched",
            "dropped",
            "errors",
            "slo_p99_ms",
            "slo_max_ms",
            "slo_violations",
        ] {
            assert!(
                bench.output_schema["properties"].get(key).is_some(),
                "bench_plugin outputSchema missing {key}"
            );
        }

        let slices = by_name(ToolName::ExtractPortSlices);
        assert_eq!(
            slices.input_schema["required"],
            serde_json::json!(["java_dir"])
        );
        assert!(slices.input_schema["properties"].get("out_dir").is_some());
        for key in [
            "schema_version",
            "plugin_name",
            "main_class",
            "java_dir",
            "total_slices",
            "slices",
            "diagnostics",
            "written_files",
        ] {
            assert!(
                slices.output_schema["properties"].get(key).is_some(),
                "extract_port_slices outputSchema missing {key}"
            );
        }
        let slice_schema = &slices.output_schema["properties"]["slices"]["items"]["properties"];
        for key in [
            "id",
            "order",
            "kind",
            "name",
            "source_file",
            "source_class",
            "method_signature",
            "body_start_line",
            "body_end_line",
            "source",
            "imports",
            "config_keys",
            "sql_tables",
            "permissions",
            "sdk_targets",
            "depends_on",
            "target_file",
        ] {
            assert!(
                slice_schema.get(key).is_some(),
                "port slice schema missing {key}"
            );
        }
        assert_eq!(
            slice_schema["kind"]["enum"],
            serde_json::json!(["scheduled_task", "command", "event_handler"])
        );
    }

    #[test]
    fn porting_and_scaffold_schemas_allow_audit_sources() {
        let specs = tool_specs();
        let scaffold = specs
            .iter()
            .find(|spec| spec.name == ToolName::ScaffoldPlugin)
            .unwrap_or_else(|| panic!("missing scaffold_plugin"));
        for key in ["name", "from_audit", "java_dir", "audit_report"] {
            assert!(
                scaffold.input_schema["properties"].get(key).is_some(),
                "scaffold_plugin missing {key}"
            );
        }
        let port = specs
            .iter()
            .find(|spec| spec.name == ToolName::PortJavaToScaffold)
            .unwrap_or_else(|| panic!("missing port_java_to_scaffold"));
        for key in [
            "java_dir",
            "audit_report",
            "name",
            "out_dir",
            "capabilities",
            "variant",
        ] {
            assert!(
                port.input_schema["properties"].get(key).is_some(),
                "port_java_to_scaffold missing {key}"
            );
        }
        let audit_report = &port.input_schema["properties"]["audit_report"];
        assert!(audit_report["oneOf"].is_array());
    }
}
