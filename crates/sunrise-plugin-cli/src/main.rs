#![forbid(unsafe_code)]

mod bench;
mod bench_harness;
mod capabilities;
mod check;
mod codegen;
mod contracts;
mod dev;
mod doctor;
mod install;
mod java_audit;
mod java_project;
mod java_syntax;
mod launcher;
mod mcp;
mod mcp_budget;
mod mcp_schema;
mod migrate;
mod oracle_gen;
mod pack;
mod port_slice;
mod rust_analysis;
mod scaffold;
mod server_build;
mod service_graph;
mod sim;
mod sim_harness;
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
            println!("sunrise-plugin {}", contracts::CLI_VERSION);
            Ok(ExitCode::SUCCESS)
        }
        "scaffold" => cmd_scaffold(&args[1..]),
        "lookup" => cmd_lookup(&args[1..]),
        "compat" => cmd_compat(&args[1..]),
        "doctor" => cmd_doctor(&args[1..]),
        "install" => install::run_cli(&args[1..]),
        "verify" => cmd_verify(&args[1..]),
        "check" => cmd_check(&args[1..]),
        "dev" => cmd_dev(&args[1..]),
        "pack" => cmd_pack(&args[1..]),
        "sim" => cmd_sim(&args[1..]),
        "audit-java" => cmd_audit_java(&args[1..]),
        "bench" => cmd_bench(&args[1..]),
        "port-slice" => cmd_port_slice(&args[1..]),
        "server-build" => server_build::run_cli(&args[1..]),
        "migrate" => migrate::run_cli(&args[1..]),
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
    let mut java_dir: Option<String> = None;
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
        } else if arg == "--java-dir" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--java-dir requires a Java plugin directory".to_owned());
            };
            java_dir = Some(value.clone());
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--java-dir=") {
            java_dir = Some(value.to_owned());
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
    if from_audit.is_some() && java_dir.is_some() {
        return Err("--from-audit cannot be combined with --java-dir".to_owned());
    }
    if name.is_none() && from_audit.is_none() && java_dir.is_none() {
        return Err(
            "scaffold requires <name> unless --from-audit or --java-dir is provided".to_owned(),
        );
    }
    let variant = match variant_raw {
        Some(raw) => Some(scaffold::ScaffoldVariant::parse(&raw)?),
        None => None,
    };
    let capabilities = match capabilities_csv {
        Some(csv) => Some(scaffold::parse_capability_csv(&csv)?),
        None => None,
    };
    let result = if let Some(java_dir) = java_dir {
        let java_path = Path::new(&java_dir);
        let output_dir = match (&out, &name) {
            (Some(out), _) => out.clone(),
            (None, Some(name)) => name.clone(),
            (None, None) => {
                let report = java_audit::audit_java_plugin(java_path)?;
                audit_output_dir(&report)?
            }
        };
        scaffold::scaffold_from_java_dir(
            Path::new(&output_dir),
            java_path,
            name.as_deref(),
            capabilities.as_deref(),
            variant,
        )?
    } else if let Some(audit_path) = from_audit {
        let raw = std::fs::read_to_string(&audit_path)
            .map_err(|err| format!("failed to read {audit_path}: {err}"))?;
        let report: contracts::JavaAuditReport = serde_json::from_str(&raw)
            .map_err(|err| format!("invalid audit JSON in {audit_path}: {err}"))?;
        let output_dir = match (&out, &name) {
            (Some(out), _) => out.clone(),
            (None, Some(name)) => name.clone(),
            (None, None) => audit_output_dir(&report)?,
        };
        scaffold::scaffold_from_report_with_variant(
            Path::new(&output_dir),
            &report,
            name.as_deref(),
            capabilities.as_deref(),
            variant,
        )?
    } else {
        let name = name.expect("name checked above");
        scaffold::scaffold_plugin_with_variant(
            &name,
            out.as_deref().map(Path::new),
            &capabilities.unwrap_or_default(),
            variant.unwrap_or(scaffold::ScaffoldVariant::Standard),
        )?
    };
    print_json(&result)?;
    Ok(ExitCode::SUCCESS)
}

fn audit_output_dir(report: &contracts::JavaAuditReport) -> Result<String, String> {
    let raw = report
        .plugin_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "audit report is missing plugin_name; provide <name> or --out".to_owned())?;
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
    Ok(trimmed.to_owned())
}

fn cmd_lookup(args: &[String]) -> Result<ExitCode, String> {
    if args.len() == 1 && (args[0] == "-h" || args[0] == "--help") {
        print_usage();
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(first) = args.first()
        && (first == "--search" || first.starts_with("--search="))
    {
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
    let mut graph_only = false;
    for arg in args {
        match arg.as_str() {
            "--cargo" | "--run-cargo" => run_cargo = true,
            "--graph" | "--service-graph" => graph_only = true,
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
    if graph_only {
        let report = service_graph::check_service_graph(Path::new(path))?;
        print_json(&report)?;
        return if report.ok {
            Ok(ExitCode::SUCCESS)
        } else {
            Ok(ExitCode::from(1))
        };
    }
    let report = check::check_plugin(Path::new(path), run_cargo)?;
    print_json(&report)?;
    if report.ok {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

fn cmd_dev(args: &[String]) -> Result<ExitCode, String> {
    let mut path: Option<String> = None;
    let mut once = false;
    let mut reload = false;
    let mut debounce_ms = 500u64;
    let mut host_raw: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "-h" || arg == "--help" {
            print_usage();
            return Ok(ExitCode::SUCCESS);
        } else if arg == "--once" {
            once = true;
            index += 1;
        } else if arg == "--reload" {
            reload = true;
            index += 1;
        } else if arg == "--debounce-ms" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--debounce-ms requires a value".to_owned());
            };
            debounce_ms = value
                .parse::<u64>()
                .map_err(|err| format!("invalid --debounce-ms '{value}': {err}"))?;
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--debounce-ms=") {
            debounce_ms = value
                .parse::<u64>()
                .map_err(|err| format!("invalid --debounce-ms '{value}': {err}"))?;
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
        } else if arg.starts_with('-') {
            return Err(format!("unknown option '{arg}'"));
        } else if path.is_none() {
            path = Some(arg.clone());
            index += 1;
        } else {
            return Err(format!("unexpected argument '{arg}'"));
        }
    }
    let path = path.ok_or_else(|| "dev requires <plugin_dir>".to_owned())?;
    let host_mode = match host_raw {
        Some(raw) => sim::SimHostMode::parse(&raw)?,
        None => sim::SimHostMode::Live,
    };
    let report = dev::run_dev(&dev::DevOptions {
        path: std::path::PathBuf::from(path),
        once,
        debounce_ms,
        reload,
        host_mode,
    })?;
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
    let mut conformance = false;
    let mut format_raw: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--conformance" {
            conformance = true;
            index += 1;
        } else if arg == "--format" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--format requires json or human".to_owned());
            };
            format_raw = Some(value.clone());
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--format=") {
            format_raw = Some(value.to_owned());
            index += 1;
        } else if arg == "--scenario" {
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
    if conformance {
        if scenario.is_some() || actions.is_some() {
            return Err("--conformance cannot be combined with --scenario or --actions".to_owned());
        }
        let format = match format_raw.as_deref() {
            None | Some("json") => "json",
            Some("human") => "human",
            Some(other) => {
                return Err(format!(
                    "invalid --format '{other}'; expected json or human"
                ));
            }
        };
        let report = sim::run_conformance(
            Path::new(&plugin_dir),
            plugin_type.as_deref(),
            host_mode.unwrap_or(sim::SimHostMode::Live),
        )?;
        if format == "human" {
            print_conformance_human(&report);
        } else {
            print_json(&report)?;
        }
        return if report.ok {
            Ok(ExitCode::SUCCESS)
        } else {
            Ok(ExitCode::from(1))
        };
    }
    if format_raw.is_some() {
        return Err("--format is only supported with --conformance".to_owned());
    }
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

fn cmd_bench(args: &[String]) -> Result<ExitCode, String> {
    let mut plugin_dir: Option<String> = None;
    let mut options = contracts::BenchOptions::default();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "-h" || arg == "--help" {
            print_usage();
            return Ok(ExitCode::SUCCESS);
        } else if arg == "--release" {
            options.release = true;
            index += 1;
        } else if arg.starts_with("--") {
            let flag = arg
                .split_once('=')
                .map(|(name, _)| name)
                .unwrap_or(arg.as_str());
            let parsed = match flag {
                "--ticks" | "--events-per-tick" | "--slo-p99-ms" | "--slo-max-ms" => {
                    parse_option_value_flag(args, &mut index, flag)?
                }
                _ => return Err(format!("unknown option '{arg}'")),
            };
            match flag {
                "--ticks" => {
                    options.ticks = parsed
                        .parse::<u64>()
                        .map_err(|err| format!("invalid --ticks '{parsed}': {err}"))?;
                }
                "--events-per-tick" => {
                    options.events_per_tick = parsed
                        .parse::<u32>()
                        .map_err(|err| format!("invalid --events-per-tick '{parsed}': {err}"))?;
                }
                "--slo-p99-ms" => {
                    options.slo_p99_ms = parsed
                        .parse::<f64>()
                        .map_err(|err| format!("invalid --slo-p99-ms '{parsed}': {err}"))?;
                }
                "--slo-max-ms" => {
                    options.slo_max_ms = parsed
                        .parse::<f64>()
                        .map_err(|err| format!("invalid --slo-max-ms '{parsed}': {err}"))?;
                }
                _ => unreachable!("flag validated above"),
            }
        } else if arg.starts_with('-') {
            return Err(format!("unknown option '{arg}'"));
        } else if plugin_dir.is_none() {
            plugin_dir = Some(arg.clone());
            index += 1;
        } else {
            return Err(format!("unexpected argument '{arg}'"));
        }
    }
    let plugin_dir = plugin_dir.ok_or_else(|| "bench requires <plugin_dir>".to_owned())?;
    options.validate()?;
    let report = bench::bench_plugin(Path::new(&plugin_dir), &options)?;
    print_json(&report)?;
    if report.ok {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

fn split_long_option(arg: &str) -> Option<(&str, &str)> {
    if !arg.starts_with("--") {
        return None;
    }
    let (flag, value) = arg.split_once('=')?;
    Some((flag, value))
}

fn parse_option_value_flag<'a>(
    args: &'a [String],
    index: &mut usize,
    flag: &str,
) -> Result<&'a str, String> {
    if let Some((_, value)) = split_long_option(&args[*index]) {
        *index += 1;
        return Ok(value);
    }
    *index += 1;
    let Some(value) = args.get(*index) else {
        return Err(format!("{flag} requires a value"));
    };
    *index += 1;
    Ok(value)
}

fn cmd_port_slice(args: &[String]) -> Result<ExitCode, String> {
    let mut java_dir: Option<String> = None;
    let mut out_dir: Option<String> = None;
    let mut markdown = false;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "-h" || arg == "--help" {
            print_usage();
            return Ok(ExitCode::SUCCESS);
        } else if arg == "--markdown" {
            markdown = true;
            index += 1;
        } else if arg == "--out-dir" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--out-dir requires a directory".to_owned());
            };
            out_dir = Some(value.clone());
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--out-dir=") {
            out_dir = Some(value.to_owned());
            index += 1;
        } else if arg.starts_with('-') {
            return Err(format!("unknown option '{arg}'"));
        } else if java_dir.is_none() {
            java_dir = Some(arg.clone());
            index += 1;
        } else {
            return Err(format!("unexpected argument '{arg}'"));
        }
    }
    let java_dir = java_dir.ok_or_else(|| "port-slice requires <java_dir>".to_owned())?;
    let mut report = port_slice::extract_port_slices(Path::new(&java_dir))?;
    if let Some(out_dir) = out_dir {
        report.written_files = port_slice::write_port_slice_files(&report, Path::new(&out_dir))?;
    }
    if markdown {
        println!("{}", port_slice::format_port_slices_markdown(&report));
    } else {
        print_json(&report)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn print_conformance_human(report: &contracts::ConformanceReport) {
    println!(
        "Conformance {} v{} (api {}, host {})",
        report.plugin_name, report.plugin_version, report.api_version, report.host
    );
    for check in &report.checks {
        let status = if check.passed { "PASS" } else { "FAIL" };
        println!("  [{status}] {}: {}", check.id, check.detail);
    }
    println!(
        "{}/{} checks passed",
        report.summary.passed, report.summary.total
    );
}

fn print_json<T: serde::Serialize>(value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| format!("failed to serialize output: {err}"))?;
    println!("{text}");
    Ok(())
}

pub(crate) fn print_usage() {
    println!(
        "sunrise-plugin - Sunrise SDK 8.2.0 plugin toolkit v0.9.2\n\
\n\
USAGE:\n\
    sunrise-plugin scaffold [name] [--capabilities <csv>] [--variant minimal|standard|storage] [--from-audit <audit.json> | --java-dir <java_dir>] [--out <dir>]\n\
    sunrise-plugin lookup <capability|list> | --search <query>\n\
    sunrise-plugin compat\n\
    sunrise-plugin doctor [path]\n\
    sunrise-plugin verify <plugin_dir>\n\
    sunrise-plugin check <path> [--cargo] [--graph]\n\
    sunrise-plugin dev <plugin_dir> [--once] [--reload] [--debounce-ms N] [--host live|bridge-strict]\n\
    sunrise-plugin pack <plugin_dir> <out.smod> [--release] [--locked]\n\
    sunrise-plugin sim <plugin_dir> [--scenario <file.sim.toml>] [--plugin-type <StructName>] [--actions \"<script>\"] [--host live|bridge-strict] [--conformance] [--format json|human]\n\
    sunrise-plugin install <plugin-id> [--catalog <path-or-url>] [--out <dir>] [--json]\n\
    sunrise-plugin install --list [--catalog <path-or-url>] [--json]\n\
    sunrise-plugin audit-java <dir> [--markdown]\n\
    sunrise-plugin bench <plugin_dir> [--ticks N] [--events-per-tick N] [--slo-p99-ms F] [--slo-max-ms F] [--release]\n\
    sunrise-plugin port-slice <java_dir> [--out-dir <dir>] [--markdown]\n\
    sunrise-plugin migrate <scan|plan|apply|rollback|ledger> ...
    sunrise-plugin server-build <manifest> [--validate-only|--plan] [--emit-project <dir>] [--no-compile] [--release] [--relock] [--lock <path>] [--artifacts <dir>]\n\
    sunrise-plugin mcp\n\
\n\
COMMANDS:\n\
    scaffold    Create a standalone SDK 8.2.0 plugin crate (optionally from audit JSON, Java sources, and variant)\n\
    lookup      Print SDK metadata and a snippet for one capability or recipe, list all, or search by query\n\
    compat      Print the SDK capability compatibility matrix\n\
    doctor      Print JSON diagnostics about the local environment and toolchain\n\
    verify      Verify a plugin directory (including the strict launcher contract) and print JSON results\n\
    check       Statically inspect src/, Cargo.toml, manifest, and service graph; --cargo also runs cargo test and clippy; --graph validates only the dependency/service contract graph\n\
    dev         Watch src/, Cargo.toml, and sunrise-mod.toml and rebuild incrementally with optional harness reload; --once runs one deterministic cycle\n\
    pack        Build the cdylib and write a .smod zip archive\n\
    sim         Boot a plugin in a temporary harness (Sim v3) and run scripted actions\n\
                (join, cmd, console_cmd, op, perm, grant_perm, deny_perm, assert_perm, tp,\n\
                place, break, assert_block, spawn_entity, open_container, give_item,\n\
                assert_inventory, assert_entity_count, tick, reload, crash_restart,\n\
                assert_msg, assert_no_msg, quit) or a .sim.toml scenario with actions or\n\
                multi-case [[cases]]; permission nodes stay fail-closed unless granted;\n\
                --host bridge-strict exposes only live host stubs to catch bridge gaps;\n\
                --conformance runs lifecycle, command <name:kind>, service contract, and\n\
                fault containment invariants with --format json|human\n\
    install     Install a catalog plugin's .smod with SHA-256 and archive verification, or list catalog plugins\n\
    audit-java  Audit a Java plugin directory and print JSON results, or Markdown migration plan with --markdown\n\
    bench       Boot a plugin in a temporary bench harness and report MSPT percentiles against SLOs\n\
    port-slice  Extract atomic Java port slices, optionally writing slice files and/or Markdown\n\
    server-build Validate a strict sunrise-server.toml manifest, emit a deterministic build plan, and generate a native server-bundle project\n\
    mcp         Run the line-delimited JSON-RPC 2.0 MCP server over stdio\n\
\n\
CAPABILITIES:\n\
    batch, chunk_world, display, inventory_tx, network,\n\
    hologram, effect, custom_entity, advancement, loot, enchantment\n\
\n\
RECIPES:\n\
    multitick_scheduler, crash_safe_persistence, world_uuid_guard,\n\
    async_off_tick_planning, tick_budget_slicing, dedicated_sqlite_wal_conn,\n\
    chunked_purge"
    );
}
