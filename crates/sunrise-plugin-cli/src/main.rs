#![forbid(unsafe_code)]

mod capabilities;
mod check;
mod doctor;
mod java_audit;
mod mcp;
mod pack;
mod scaffold;
mod sim;
mod verify;

use std::path::Path;
use std::process::ExitCode;

use serde_json::{Value, json};

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("sunrise-plugin: {err}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        print_usage();
        return Ok(ExitCode::from(2));
    };
    match command {
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(ExitCode::SUCCESS)
        }
        "-V" | "--version" => {
            println!("sunrise-plugin {}", env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::SUCCESS)
        }
        "scaffold" => cmd_scaffold(&args[1..]),
        "lookup" => cmd_lookup(&args[1..]),
        "compat" => cmd_compat(&args[1..]),
        "doctor" => cmd_doctor(&args[1..]),
        "verify" => cmd_verify(&args[1..]),
        "check" => cmd_check(&args[1..]),
        "pack" => cmd_pack(&args[1..]),
        "sim" => cmd_sim(&args[1..]),
        "audit-java" => cmd_audit_java(&args[1..]),
        "mcp" => {
            if args.len() > 1 {
                return Err("mcp takes no arguments".to_owned());
            }
            mcp::serve_stdio()?;
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!(
            "unknown command '{other}'; run `sunrise-plugin --help`"
        )),
    }
}

fn cmd_scaffold(args: &[String]) -> Result<ExitCode, String> {
    let mut name: Option<String> = None;
    let mut out: Option<String> = None;
    let mut capabilities_csv: Option<String> = None;
    let mut variant_raw: Option<String> = None;
    let mut from_audit: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--out" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--out requires a directory".to_owned());
            };
            out = Some(value.clone());
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--out=") {
            out = Some(value.to_owned());
            index += 1;
        } else if arg == "--capabilities" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--capabilities requires a comma-separated list".to_owned());
            };
            capabilities_csv = Some(value.clone());
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--capabilities=") {
            capabilities_csv = Some(value.to_owned());
            index += 1;
        } else if arg == "--variant" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--variant requires minimal, standard, or storage".to_owned());
            };
            variant_raw = Some(value.clone());
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--variant=") {
            variant_raw = Some(value.to_owned());
            index += 1;
        } else if arg == "--from-audit" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--from-audit requires an audit JSON path".to_owned());
            };
            from_audit = Some(value.clone());
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--from-audit=") {
            from_audit = Some(value.to_owned());
            index += 1;
        } else if arg == "-h" || arg == "--help" {
            print_usage();
            return Ok(ExitCode::SUCCESS);
        } else if arg.starts_with('-') {
            return Err(format!("unknown option '{arg}'"));
        } else if name.is_none() {
            name = Some(arg.clone());
            index += 1;
        } else {
            return Err(format!("unexpected argument '{arg}'"));
        }
    }
    let name = name.ok_or_else(|| "scaffold requires <name>".to_owned())?;
    let variant = match variant_raw {
        Some(raw) => Some(scaffold::ScaffoldVariant::parse(&raw)?),
        None => None,
    };
    let result = if let Some(audit_path) = from_audit {
        let output_dir = out.unwrap_or_else(|| name.clone());
        scaffold::scaffold_from_audit_with_variant(
            Path::new(&output_dir),
            Path::new(&audit_path),
            variant,
        )?
    } else {
        let selected = match capabilities_csv {
            Some(csv) => scaffold::parse_capability_csv(&csv)?,
            None => Vec::new(),
        };
        scaffold::scaffold_plugin_with_variant(
            &name,
            out.as_deref().map(Path::new),
            &selected,
            variant.unwrap_or(scaffold::ScaffoldVariant::Standard),
        )?
    };
    print_json(&result)?;
    Ok(ExitCode::SUCCESS)
}

fn cmd_lookup(args: &[String]) -> Result<ExitCode, String> {
    if args.len() == 1 && (args[0] == "-h" || args[0] == "--help") {
        print_usage();
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(first) = args.first() {
        if first == "--search" || first.starts_with("--search=") {
            let query = if first == "--search" {
                if args.len() != 2 {
                    return Err("lookup --search requires exactly one query".to_owned());
                }
                args[1].as_str()
            } else {
                if args.len() != 1 {
                    return Err("lookup --search requires exactly one query".to_owned());
                }
                first.strip_prefix("--search=").unwrap_or_default()
            };
            if query.trim().is_empty() {
                return Err("lookup --search requires a non-empty query".to_owned());
            }
            let matches = capabilities::search_capabilities(query);
            print_json(&json!({ "query": query, "matches": matches }))?;
            return Ok(ExitCode::SUCCESS);
        }
    }
    if args.len() != 1 {
        return Err(
            "lookup requires exactly one argument: <capability|list> or --search <query>"
                .to_owned(),
        );
    }
    if args[0] == "list" {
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
        print_json(&json!({ "capabilities": summaries }))?;
        return Ok(ExitCode::SUCCESS);
    }
    let id = args[0].as_str();
    let Some(capability) = capabilities::find(id) else {
        return Err(format!(
            "unknown capability '{id}'; valid capabilities: {}",
            capabilities::ids().join(", ")
        ));
    };
    print_json(capability)?;
    Ok(ExitCode::SUCCESS)
}

fn cmd_compat(args: &[String]) -> Result<ExitCode, String> {
    if let Some(arg) = args.first() {
        if arg == "-h" || arg == "--help" {
            print_usage();
            return Ok(ExitCode::SUCCESS);
        }
        return Err(format!("compat takes no arguments (got '{arg}')"));
    }
    let matrix = capabilities::compat_matrix();
    print_json(&matrix)?;
    Ok(ExitCode::SUCCESS)
}

fn cmd_doctor(args: &[String]) -> Result<ExitCode, String> {
    let mut path: Option<String> = None;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return Ok(ExitCode::SUCCESS);
            }
            other if other.starts_with('-') => return Err(format!("unknown option '{other}'")),
            other if path.is_none() => path = Some(other.to_owned()),
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }
    let report = doctor::run_doctor(path.as_deref().map(Path::new));
    print_json(&report)?;
    if report.ok {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

fn cmd_verify(args: &[String]) -> Result<ExitCode, String> {
    let mut path: Option<String> = None;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return Ok(ExitCode::SUCCESS);
            }
            other if other.starts_with('-') => return Err(format!("unknown option '{other}'")),
            other if path.is_none() => path = Some(other.to_owned()),
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }
    let path = path.ok_or_else(|| "verify requires <plugin_dir>".to_owned())?;
    let report = verify::run_verify(Path::new(&path))?;
    print_json(&report)?;
    if report.ok {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

fn cmd_check(args: &[String]) -> Result<ExitCode, String> {
    let mut path: Option<&str> = None;
    let mut run_cargo = false;
    for arg in args {
        match arg.as_str() {
            "--cargo" | "--run-cargo" => run_cargo = true,
            "-h" | "--help" => {
                print_usage();
                return Ok(ExitCode::SUCCESS);
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option '{other}'"));
            }
            other if path.is_none() => path = Some(other),
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }
    let path = path.ok_or_else(|| "check requires <path>".to_owned())?;
    let report = check::check_plugin(Path::new(path), run_cargo)?;
    print_json(&report)?;
    if report.ok {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

fn cmd_pack(args: &[String]) -> Result<ExitCode, String> {
    let mut positional: Vec<&str> = Vec::new();
    let mut release = false;
    let mut locked = false;
    for arg in args {
        match arg.as_str() {
            "--release" => release = true,
            "--locked" => locked = true,
            "-h" | "--help" => {
                print_usage();
                return Ok(ExitCode::SUCCESS);
            }
            other if other.starts_with('-') => return Err(format!("unknown option '{other}'")),
            other => positional.push(other),
        }
    }
    if positional.len() != 2 {
        return Err("pack requires <plugin_dir> <out.smod>".to_owned());
    }
    let result = pack::pack_plugin_with_options(
        Path::new(positional[0]),
        Path::new(positional[1]),
        release,
        locked,
    )?;
    print_json(&result)?;
    Ok(ExitCode::SUCCESS)
}

fn cmd_audit_java(args: &[String]) -> Result<ExitCode, String> {
    let mut dir: Option<&str> = None;
    let mut markdown = false;
    for arg in args {
        match arg.as_str() {
            "--markdown" => markdown = true,
            "-h" | "--help" => {
                print_usage();
                return Ok(ExitCode::SUCCESS);
            }
            other if other.starts_with('-') => return Err(format!("unknown option '{other}'")),
            other if dir.is_none() => dir = Some(other),
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }
    let dir = dir.ok_or_else(|| "audit-java requires <dir>".to_owned())?;
    let report = java_audit::audit_java_plugin(Path::new(dir))?;
    if markdown {
        println!("{}", java_audit::format_migration_plan_markdown(&report));
    } else {
        print_json(&report)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_sim(args: &[String]) -> Result<ExitCode, String> {
    let mut plugin_dir: Option<String> = None;
    let mut scenario: Option<String> = None;
    let mut plugin_type: Option<String> = None;
    let mut actions: Option<String> = None;
    let mut host_raw: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--scenario" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--scenario requires a .sim.toml path".to_owned());
            };
            scenario = Some(value.clone());
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--scenario=") {
            scenario = Some(value.to_owned());
            index += 1;
        } else if arg == "--plugin-type" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--plugin-type requires a struct name".to_owned());
            };
            plugin_type = Some(value.clone());
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--plugin-type=") {
            plugin_type = Some(value.to_owned());
            index += 1;
        } else if arg == "--actions" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--actions requires an action script".to_owned());
            };
            actions = Some(value.clone());
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--actions=") {
            actions = Some(value.to_owned());
            index += 1;
        } else if arg == "--host" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--host requires live or bridge-strict".to_owned());
            };
            host_raw = Some(value.clone());
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--host=") {
            host_raw = Some(value.to_owned());
            index += 1;
        } else if arg == "-h" || arg == "--help" {
            print_usage();
            return Ok(ExitCode::SUCCESS);
        } else if arg.starts_with('-') {
            return Err(format!("unknown option '{arg}'"));
        } else if plugin_dir.is_none() {
            plugin_dir = Some(arg.clone());
            index += 1;
        } else {
            return Err(format!("unexpected argument '{arg}'"));
        }
    }
    let plugin_dir = plugin_dir.ok_or_else(|| "sim requires <plugin_dir>".to_owned())?;
    let host_mode = match host_raw {
        Some(raw) => Some(sim::SimHostMode::parse(&raw)?),
        None => None,
    };
    let result = if let Some(scenario) = scenario {
        if plugin_type.is_some() || actions.is_some() {
            return Err("--scenario cannot be combined with --plugin-type or --actions".to_owned());
        }
        if host_mode.is_some() {
            return Err("--scenario cannot be combined with --host".to_owned());
        }
        sim::run_sim_scenario(Path::new(&plugin_dir), Path::new(&scenario))?
    } else if let Some(host_mode) = host_mode {
        sim::sim_plugin_with_host(
            Path::new(&plugin_dir),
            plugin_type.as_deref(),
            actions
                .as_deref()
                .unwrap_or("join TestPlayer; tick 5; quit TestPlayer"),
            host_mode,
        )?
    } else {
        sim::sim_plugin(
            Path::new(&plugin_dir),
            plugin_type.as_deref(),
            actions.as_deref(),
        )?
    };
    print_json(&result)?;
    if result.errors.is_empty() {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

fn print_json<T: serde::Serialize>(value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| format!("failed to serialize output: {err}"))?;
    println!("{text}");
    Ok(())
}

fn print_usage() {
    println!(
        "sunrise-plugin - Sunrise SDK 8.1.2 plugin toolkit v0.5.0\n\
\n\
USAGE:\n\
    sunrise-plugin scaffold <name> [--capabilities <csv>] [--variant minimal|standard|storage] [--from-audit <audit.json>] [--out <dir>]\n\
    sunrise-plugin lookup <capability|list> | --search <query>\n\
    sunrise-plugin compat\n\
    sunrise-plugin doctor [path]\n\
    sunrise-plugin verify <plugin_dir>\n\
    sunrise-plugin check <path> [--cargo]\n\
    sunrise-plugin pack <plugin_dir> <out.smod> [--release] [--locked]\n\
    sunrise-plugin sim <plugin_dir> [--scenario <file.sim.toml>] [--plugin-type <StructName>] [--actions \"<script>\"] [--host live|bridge-strict]\n\
    sunrise-plugin audit-java <dir> [--markdown]\n\
    sunrise-plugin mcp\n\
\n\
COMMANDS:\n\
    scaffold    Create a standalone SDK 8.1.2 plugin crate (optionally from audit JSON and variant)\n\
    lookup      Print SDK metadata and a snippet for one capability or recipe, list all, or search by query\n\
    compat      Print the SDK capability compatibility matrix\n\
    doctor      Print JSON diagnostics about the local environment and toolchain\n\
    verify      Verify a plugin directory and print JSON results\n\
    check       Statically inspect src/, Cargo.toml, and manifest; --cargo also runs cargo test and clippy\n\
    pack        Build the cdylib and write a .smod zip archive\n\
    sim         Boot a plugin in a temporary harness and run scripted actions\n\
                (join, cmd, place, break, tick, assert_msg, quit) or a .sim.toml scenario;\n\
                --host bridge-strict exposes only live host stubs to catch bridge gaps\n\
    audit-java  Audit a Java plugin directory and print JSON results, or Markdown migration plan with --markdown\n\
    mcp         Run the line-delimited JSON-RPC 2.0 MCP server over stdio\n\
\n\
CAPABILITIES:\n\
    batch, chunk_world, display, inventory_tx, network,\n\
    hologram, effect, custom_entity, advancement, loot, enchantment\n\
\n\
RECIPES:\n\
    multitick_scheduler, crash_safe_persistence, world_uuid_guard"
    );
}
