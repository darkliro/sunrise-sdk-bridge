//! Generates and runs a temporary harness crate that boots a plugin in an in-process host.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;

pub use crate::contracts::{
    Action, HarnessSpec, PermExpectation, SimCase, SimCaseResult, SimResult,
};
use crate::sim_harness::{
    CONFORMANCE_OUTPUT_MARKER, OUTPUT_MARKER, render_conformance_main, render_harness_cargo_toml,
    render_harness_main,
};

const DEFAULT_ACTIONS: &str = "join TestPlayer; tick 5; quit TestPlayer";
const DEFAULT_TIMEOUT_SECS: u64 = 60;
const DEFAULT_CASE_NAME: &str = "default";

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimHostMode {
    Live,
    BridgeStrict,
}

impl SimHostMode {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim() {
            "live" => Ok(Self::Live),
            "bridge-strict" => Ok(Self::BridgeStrict),
            other => Err(format!(
                "invalid sim host mode '{other}'; expected 'live' or 'bridge-strict'"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimScenario {
    pub plugin_type: Option<String>,
    pub actions: Option<Vec<String>>,
    pub host: Option<String>,
    pub timeout_secs: Option<u64>,
    pub cases: Option<Vec<SimCase>>,
}

pub fn parse_sim_scenario(content: &str) -> Result<SimScenario, String> {
    let scenario: SimScenario =
        toml::from_str(content).map_err(|err| format!("invalid sim scenario TOML: {err}"))?;
    match (&scenario.actions, &scenario.cases) {
        (Some(_), Some(_)) => {
            return Err(
                "sim scenario must define either `actions` or `cases`, not both".to_owned(),
            );
        }
        (None, None) => {
            return Err("sim scenario must define at least one action".to_owned());
        }
        (Some(actions), None) => {
            validate_scenario_actions(actions, "sim scenario")?;
            validate_host_and_timeout(
                "sim scenario",
                scenario.host.as_deref(),
                scenario.timeout_secs,
            )?;
        }
        (None, Some(cases)) => {
            if cases.is_empty() {
                return Err("sim scenario must define at least one case".to_owned());
            }
            for case in cases {
                if case.name.trim().is_empty() {
                    return Err("sim case name must not be empty".to_owned());
                }
                let scope = format!("sim case '{}'", case.name);
                validate_scenario_actions(&case.actions, &scope)?;
                validate_host_and_timeout(&scope, case.host.as_deref(), case.timeout_secs)?;
            }
            validate_host_and_timeout(
                "sim scenario",
                scenario.host.as_deref(),
                scenario.timeout_secs,
            )?;
        }
    }
    Ok(scenario)
}

fn validate_scenario_actions(actions: &[String], scope: &str) -> Result<(), String> {
    if actions.is_empty() {
        return Err(format!("{scope} must define at least one action"));
    }
    if actions.iter().any(|action| action.trim().is_empty()) {
        return Err(format!("{scope} actions must not be empty"));
    }
    Ok(())
}

fn validate_host_and_timeout(
    scope: &str,
    host: Option<&str>,
    timeout_secs: Option<u64>,
) -> Result<(), String> {
    if let Some(host) = host {
        SimHostMode::parse(host)?;
    }
    if timeout_secs == Some(0) {
        return Err(format!("{scope} timeout_secs must be greater than 0"));
    }
    Ok(())
}

fn resolve_cases(scenario: &SimScenario) -> Result<Vec<SimCase>, String> {
    match (&scenario.actions, &scenario.cases) {
        (Some(actions), None) => Ok(vec![SimCase {
            name: DEFAULT_CASE_NAME.to_owned(),
            actions: actions.clone(),
            host: scenario.host.clone(),
            timeout_secs: scenario.timeout_secs,
        }]),
        (None, Some(cases)) if !cases.is_empty() => Ok(cases
            .iter()
            .map(|case| SimCase {
                name: case.name.clone(),
                actions: case.actions.clone(),
                host: case.host.clone().or_else(|| scenario.host.clone()),
                timeout_secs: case.timeout_secs.or(scenario.timeout_secs),
            })
            .collect()),
        (Some(_), Some(_)) => {
            Err("sim scenario must define either `actions` or `cases`, not both".to_owned())
        }
        _ => Err("sim scenario must define at least one action".to_owned()),
    }
}

pub fn run_sim_scenario(plugin_dir: &Path, scenario_path: &Path) -> Result<SimResult, String> {
    let content = fs::read_to_string(scenario_path)
        .map_err(|err| format!("failed to read {}: {err}", scenario_path.display()))?;
    let scenario = parse_sim_scenario(&content)?;
    let cases = resolve_cases(&scenario)?;
    let mut case_results = Vec::with_capacity(cases.len());
    for case in cases {
        let host_mode = match case.host.as_deref() {
            Some(host) => SimHostMode::parse(host)?,
            None => SimHostMode::Live,
        };
        let timeout_secs = case.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
        let script = case.actions.join("; ");
        let result = run_sim_case(
            plugin_dir,
            scenario.plugin_type.as_deref(),
            &case.name,
            &script,
            host_mode,
            timeout_secs,
        )?;
        case_results.push(result);
    }
    Ok(aggregate_case_results(case_results))
}

fn aggregate_case_results(cases: Vec<SimCaseResult>) -> SimResult {
    let enabled = !cases.is_empty() && cases.iter().all(|case| case.enabled);
    let disabled = !cases.is_empty() && cases.iter().all(|case| case.disabled);
    let actions_executed = cases.iter().map(|case| case.actions_executed).sum();
    let ticks_advanced = cases.iter().map(|case| case.ticks_advanced).sum();
    let command_results = cases
        .iter()
        .flat_map(|case| case.command_results.iter().cloned())
        .collect();
    let errors = cases
        .iter()
        .flat_map(|case| case.errors.iter().cloned())
        .collect();
    let error_frames = cases
        .iter()
        .flat_map(|case| case.error_frames.iter().cloned())
        .collect();
    let bridge_strict_mode = cases.iter().any(|case| case.bridge_strict_mode);
    SimResult {
        enabled,
        disabled,
        actions_executed,
        ticks_advanced,
        command_results,
        errors,
        error_frames,
        bridge_strict_mode,
        cases,
    }
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Result<Self, String> {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-plugin-sim-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path)
            .map_err(|err| format!("failed to create {}: {err}", path.display()))?;
        Ok(Self { path })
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

#[derive(Debug, Deserialize)]
struct HarnessConformance {
    plugin_name: String,
    plugin_version: String,
    api_version: String,
    host: String,
    checks: Vec<HarnessConformanceCheck>,
}

#[derive(Debug, Deserialize)]
struct HarnessConformanceCheck {
    id: String,
    category: String,
    passed: bool,
    detail: String,
}

pub fn run_conformance(
    plugin_dir: &Path,
    plugin_type: Option<&str>,
    host_mode: SimHostMode,
) -> Result<crate::contracts::ConformanceReport, String> {
    if !plugin_dir.is_dir() {
        return Err(format!(
            "plugin directory {} does not exist",
            plugin_dir.display()
        ));
    }
    let plugin_dir = fs::canonicalize(plugin_dir)
        .map_err(|err| format!("failed to resolve {}: {err}", plugin_dir.display()))?;
    let cargo_path = plugin_dir.join("Cargo.toml");
    let cargo_toml = fs::read_to_string(&cargo_path)
        .map_err(|err| format!("failed to read {}: {err}", cargo_path.display()))?;
    let crate_name = crate_name_from_cargo_toml(&cargo_toml)?;
    let crate_ident = crate_name.replace('-', "_");
    let sdk_dependency = sdk_dependency_from_cargo_toml(&cargo_toml, &plugin_dir)?;
    let struct_name = match plugin_type {
        Some(name) => {
            validate_ident(name)?;
            name.to_owned()
        }
        None => detect_plugin_struct(&plugin_dir)?,
    };
    let manifest_path = plugin_dir.join("sunrise-mod.toml");
    let manifest = fs::read_to_string(&manifest_path).ok();
    let mut contract_issues = Vec::new();
    let mut expected_services = 0usize;
    let mut expected_requires = 0usize;
    if let Some(text) = &manifest {
        match crate::launcher::parse_launcher_manifest(text) {
            Ok(parsed) => {
                expected_services = parsed.provides.len();
                expected_requires = parsed.requires.len();
                for provide in &parsed.provides {
                    if provide.name.trim().is_empty() {
                        contract_issues.push("provided service has an empty name".to_owned());
                    }
                    if let Some(version) = &provide.version
                        && crate::service_graph::parse_version(version).is_none()
                    {
                        contract_issues.push(format!(
                            "provided service '{}' has invalid version {version:?}",
                            provide.name
                        ));
                    }
                }
                for require in &parsed.requires {
                    if require.name.trim().is_empty() {
                        contract_issues.push("required service has an empty name".to_owned());
                    }
                    if let Some(version) = &require.version
                        && crate::service_graph::parse_version(version).is_none()
                    {
                        contract_issues.push(format!(
                            "required service '{}' has invalid version {version:?}",
                            require.name
                        ));
                    }
                }
            }
            Err(diags) => {
                for diagnostic in diags {
                    contract_issues.push(diagnostic.message);
                }
            }
        }
    }

    let harness = TempDir::new()?;
    fs::create_dir_all(harness.path().join("src"))
        .map_err(|err| format!("failed to create harness src: {err}"))?;
    let cargo = render_harness_cargo_toml(&crate_name, &crate_ident, &plugin_dir, &sdk_dependency);
    let main_rs = render_conformance_main(
        &crate_ident,
        &struct_name,
        expected_services,
        matches!(host_mode, SimHostMode::BridgeStrict),
    );
    fs::write(harness.path().join("Cargo.toml"), cargo)
        .map_err(|err| format!("failed to write harness Cargo.toml: {err}"))?;
    fs::write(harness.path().join("src").join("main.rs"), main_rs)
        .map_err(|err| format!("failed to write harness main.rs: {err}"))?;
    let output = run_harness(harness.path(), &plugin_dir, DEFAULT_TIMEOUT_SECS)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let json_line = stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(CONFORMANCE_OUTPUT_MARKER))
        .ok_or_else(|| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            format!(
                "conformance harness produced no summary (stderr: {})",
                stderr.trim()
            )
        })?;
    let parsed = serde_json::from_str::<HarnessConformance>(json_line)
        .map_err(|err| format!("failed to parse conformance harness output: {err}"))?;
    let mut checks: Vec<crate::contracts::ConformanceCheck> = parsed
        .checks
        .into_iter()
        .map(|check| crate::contracts::ConformanceCheck {
            id: check.id,
            category: check.category,
            passed: check.passed,
            detail: check.detail,
        })
        .collect();
    checks.insert(
        0,
        crate::contracts::ConformanceCheck {
            id: "service_contracts.declarations".to_owned(),
            category: "services".to_owned(),
            passed: contract_issues.is_empty(),
            detail: if contract_issues.is_empty() {
                format!(
                    "validated {} provided and {} required service contract declaration(s)",
                    expected_services, expected_requires
                )
            } else {
                contract_issues.join("; ")
            },
        },
    );
    let passed = checks.iter().filter(|check| check.passed).count();
    let total = checks.len();
    Ok(crate::contracts::ConformanceReport {
        path: plugin_dir.display().to_string(),
        plugin_name: parsed.plugin_name,
        plugin_version: parsed.plugin_version,
        api_version: parsed.api_version,
        host: parsed.host,
        ok: passed == total,
        checks,
        summary: crate::contracts::ConformanceSummary {
            total,
            passed,
            failed: total - passed,
        },
    })
}

pub fn sim_plugin(
    plugin_dir: &Path,
    plugin_type: Option<&str>,
    actions: Option<&str>,
) -> Result<SimResult, String> {
    sim_plugin_with_options(
        plugin_dir,
        plugin_type,
        actions,
        SimHostMode::Live,
        DEFAULT_TIMEOUT_SECS,
    )
}

pub fn sim_plugin_with_host(
    plugin_dir: &Path,
    plugin_type: Option<&str>,
    actions_str: &str,
    host_mode: SimHostMode,
) -> Result<SimResult, String> {
    sim_plugin_with_options(
        plugin_dir,
        plugin_type,
        Some(actions_str),
        host_mode,
        DEFAULT_TIMEOUT_SECS,
    )
}

fn sim_plugin_with_options(
    plugin_dir: &Path,
    plugin_type: Option<&str>,
    actions: Option<&str>,
    host_mode: SimHostMode,
    timeout_secs: u64,
) -> Result<SimResult, String> {
    let script = actions.unwrap_or(DEFAULT_ACTIONS);
    let case = run_sim_case(
        plugin_dir,
        plugin_type,
        DEFAULT_CASE_NAME,
        script,
        host_mode,
        timeout_secs,
    )?;
    Ok(aggregate_case_results(vec![case]))
}

fn run_sim_case(
    plugin_dir: &Path,
    plugin_type: Option<&str>,
    case_name: &str,
    script: &str,
    host_mode: SimHostMode,
    timeout_secs: u64,
) -> Result<SimCaseResult, String> {
    if timeout_secs == 0 {
        return Err("sim timeout_secs must be greater than 0".to_owned());
    }
    if !plugin_dir.is_dir() {
        return Err(format!(
            "plugin directory {} does not exist",
            plugin_dir.display()
        ));
    }
    let plugin_dir = fs::canonicalize(plugin_dir)
        .map_err(|err| format!("failed to resolve {}: {err}", plugin_dir.display()))?;
    let cargo_path = plugin_dir.join("Cargo.toml");
    let cargo_toml = fs::read_to_string(&cargo_path)
        .map_err(|err| format!("failed to read {}: {err}", cargo_path.display()))?;
    let crate_name = crate_name_from_cargo_toml(&cargo_toml)?;
    let crate_ident = crate_name.replace('-', "_");
    let sdk_dependency = sdk_dependency_from_cargo_toml(&cargo_toml, &plugin_dir)?;

    let struct_name = match plugin_type {
        Some(name) => {
            validate_ident(name)?;
            name.to_owned()
        }
        None => detect_plugin_struct(&plugin_dir)?,
    };

    let parsed = parse_actions(script)?;

    let harness = TempDir::new()?;
    fs::create_dir_all(harness.path().join("src"))
        .map_err(|err| format!("failed to create harness src: {err}"))?;
    let cargo = render_harness_cargo_toml(&crate_name, &crate_ident, &plugin_dir, &sdk_dependency);
    let main_rs = render_harness_main(&HarnessSpec {
        crate_ident: &crate_ident,
        struct_name: &struct_name,
        case_name,
        actions: &parsed,
        bridge_strict: matches!(host_mode, SimHostMode::BridgeStrict),
    });
    fs::write(harness.path().join("Cargo.toml"), cargo)
        .map_err(|err| format!("failed to write harness Cargo.toml: {err}"))?;
    fs::write(harness.path().join("src").join("main.rs"), main_rs)
        .map_err(|err| format!("failed to write harness main.rs: {err}"))?;

    let output = run_harness(harness.path(), &plugin_dir, timeout_secs)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let json_line = stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(OUTPUT_MARKER))
        .ok_or_else(|| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            format!(
                "sim harness produced no summary (stderr: {})",
                stderr.trim()
            )
        })?;
    let mut result = serde_json::from_str::<SimCaseResult>(json_line)
        .map_err(|err| format!("failed to parse sim harness output: {err}"))?;
    result.name = case_name.to_owned();
    result.bridge_strict_mode = matches!(host_mode, SimHostMode::BridgeStrict);
    Ok(result)
}

fn run_harness(
    harness_dir: &Path,
    plugin_dir: &Path,
    timeout_secs: u64,
) -> Result<std::process::Output, String> {
    let stdout_path = harness_dir.join("harness.stdout");
    let stderr_path = harness_dir.join("harness.stderr");
    let stdout_file = fs::File::create(&stdout_path)
        .map_err(|err| format!("failed to create {}: {err}", stdout_path.display()))?;
    let stderr_file = fs::File::create(&stderr_path)
        .map_err(|err| format!("failed to create {}: {err}", stderr_path.display()))?;
    let mut command = Command::new("cargo");
    command
        .current_dir(harness_dir)
        .arg("run")
        .arg("--quiet")
        .arg("--manifest-path")
        .arg(harness_dir.join("Cargo.toml"))
        .stdout(std::process::Stdio::from(stdout_file))
        .stderr(std::process::Stdio::from(stderr_file));
    if std::env::var_os("CARGO_TARGET_DIR").is_none() {
        command.env("CARGO_TARGET_DIR", plugin_dir.join("target"));
    }
    let mut child = command
        .spawn()
        .map_err(|err| format!("failed to run cargo for sim harness: {err}"))?;
    let timeout = std::time::Duration::from_secs(timeout_secs);
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("sim harness timed out after {timeout_secs}s"));
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(err) => {
                let _ = child.kill();
                return Err(format!("failed to wait for sim harness: {err}"));
            }
        }
    };
    let stdout = fs::read(&stdout_path).unwrap_or_default();
    let stderr = fs::read(&stderr_path).unwrap_or_default();
    let output = std::process::Output {
        status,
        stdout,
        stderr,
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "sim harness build/run failed ({}): {}",
            output.status,
            stderr.trim()
        ));
    }
    Ok(output)
}

pub fn parse_actions(script: &str) -> Result<Vec<Action>, String> {
    let mut actions = Vec::new();
    for raw in script.split(';') {
        let statement = raw.trim();
        if statement.is_empty() {
            continue;
        }
        let mut parts = statement.splitn(2, char::is_whitespace);
        let keyword = parts.next().unwrap_or_default();
        let rest = parts.next().unwrap_or_default().trim();
        match keyword {
            "join" => {
                let player = single_token(rest, statement)?;
                actions.push(Action::Join(player.to_owned()));
            }
            "quit" => {
                let player = single_token(rest, statement)?;
                actions.push(Action::Quit(player.to_owned()));
            }
            "tick" => {
                let count_raw = single_token(rest, statement)?;
                let count = count_raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid tick count in action '{statement}'"))?;
                actions.push(Action::Tick(count));
            }
            "cmd" => {
                let mut cmd_parts = rest.splitn(2, char::is_whitespace);
                let player = cmd_parts.next().unwrap_or_default().trim();
                let command = cmd_parts.next().unwrap_or_default().trim();
                if player.is_empty() || command.is_empty() {
                    return Err(format!(
                        "cmd action requires `<player> <command>`: '{statement}'"
                    ));
                }
                actions.push(Action::Command {
                    player: player.to_owned(),
                    command: command.to_owned(),
                });
            }
            "console_cmd" => {
                if rest.is_empty() {
                    return Err(format!(
                        "console_cmd action requires `<command>`: '{statement}'"
                    ));
                }
                actions.push(Action::ConsoleCommand(rest.to_owned()));
            }
            "op" => {
                let player = single_token(rest, statement)?;
                actions.push(Action::Op(player.to_owned()));
            }
            "perm" | "grant_perm" => {
                let (player, permission) = perm_args(rest, keyword, statement)?;
                actions.push(Action::GrantPerm { player, permission });
            }
            "deny_perm" => {
                let (player, permission) = perm_args(rest, keyword, statement)?;
                actions.push(Action::DenyPerm { player, permission });
            }
            "assert_perm" => {
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                if tokens.len() != 3 {
                    return Err(format!(
                        "assert_perm action requires `<player> <permission> <true|false|undefined>`: '{statement}'"
                    ));
                }
                let expected = match tokens[2] {
                    "true" => PermExpectation::True,
                    "false" => PermExpectation::False,
                    "undefined" => PermExpectation::Undefined,
                    other => {
                        return Err(format!(
                            "invalid assert_perm expectation '{other}' in action '{statement}'; expected true, false, or undefined"
                        ));
                    }
                };
                actions.push(Action::AssertPerm {
                    player: tokens[0].to_owned(),
                    permission: tokens[1].to_owned(),
                    expected,
                });
            }
            "tp" => {
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                if tokens.len() != 4 && tokens.len() != 5 {
                    return Err(format!(
                        "tp action requires `<player> <x> <y> <z> [world]`: '{statement}'"
                    ));
                }
                let x = parse_decimal(tokens[1], statement)?;
                let y = parse_decimal(tokens[2], statement)?;
                let z = parse_decimal(tokens[3], statement)?;
                let world = tokens.get(4).copied().unwrap_or("world");
                actions.push(Action::Teleport {
                    player: tokens[0].to_owned(),
                    x,
                    y,
                    z,
                    world: world.to_owned(),
                });
            }
            "place" => {
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                if tokens.len() != 5 && tokens.len() != 6 {
                    return Err(format!(
                        "place action requires `<player> <x> <y> <z> <material> [world]`: '{statement}'"
                    ));
                }
                let x = parse_coordinate(tokens[1], statement)?;
                let y = parse_coordinate(tokens[2], statement)?;
                let z = parse_coordinate(tokens[3], statement)?;
                let world = tokens.get(5).copied().unwrap_or("world");
                actions.push(Action::Place {
                    player: tokens[0].to_owned(),
                    x,
                    y,
                    z,
                    material: tokens[4].to_owned(),
                    world: world.to_owned(),
                });
            }
            "break" => {
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                if tokens.len() != 4 && tokens.len() != 5 {
                    return Err(format!(
                        "break action requires `<player> <x> <y> <z> [world]`: '{statement}'"
                    ));
                }
                let x = parse_coordinate(tokens[1], statement)?;
                let y = parse_coordinate(tokens[2], statement)?;
                let z = parse_coordinate(tokens[3], statement)?;
                let world = tokens.get(4).copied().unwrap_or("world");
                actions.push(Action::Break {
                    player: tokens[0].to_owned(),
                    x,
                    y,
                    z,
                    world: world.to_owned(),
                });
            }
            "assert_block" => {
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                if tokens.len() != 4 && tokens.len() != 5 {
                    return Err(format!(
                        "assert_block action requires `<x> <y> <z> <material> [world]`: '{statement}'"
                    ));
                }
                let x = parse_coordinate(tokens[0], statement)?;
                let y = parse_coordinate(tokens[1], statement)?;
                let z = parse_coordinate(tokens[2], statement)?;
                let world = tokens.get(4).copied().unwrap_or("world");
                actions.push(Action::AssertBlock {
                    x,
                    y,
                    z,
                    material: tokens[3].to_owned(),
                    world: world.to_owned(),
                });
            }
            "spawn_entity" => {
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                if tokens.len() != 4 && tokens.len() != 5 {
                    return Err(format!(
                        "spawn_entity action requires `<x> <y> <z> <entity_type> [world]`: '{statement}'"
                    ));
                }
                let x = parse_decimal(tokens[0], statement)?;
                let y = parse_decimal(tokens[1], statement)?;
                let z = parse_decimal(tokens[2], statement)?;
                let world = tokens.get(4).copied().unwrap_or("world");
                actions.push(Action::SpawnEntity {
                    x,
                    y,
                    z,
                    entity_type: tokens[3].to_owned(),
                    world: world.to_owned(),
                });
            }
            "open_container" => {
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                if tokens.len() != 5 && tokens.len() != 6 {
                    return Err(format!(
                        "open_container action requires `<player> <x> <y> <z> <kind> [world]`: '{statement}'"
                    ));
                }
                let x = parse_coordinate(tokens[1], statement)?;
                let y = parse_coordinate(tokens[2], statement)?;
                let z = parse_coordinate(tokens[3], statement)?;
                let world = tokens.get(5).copied().unwrap_or("world");
                actions.push(Action::OpenContainer {
                    player: tokens[0].to_owned(),
                    x,
                    y,
                    z,
                    kind: tokens[4].to_owned(),
                    world: world.to_owned(),
                });
            }
            "give_item" => {
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                if tokens.len() != 3 {
                    return Err(format!(
                        "give_item action requires `<player> <material> <count>`: '{statement}'"
                    ));
                }
                let count = parse_count(tokens[2], "give_item", statement)?;
                actions.push(Action::GiveItem {
                    player: tokens[0].to_owned(),
                    material: tokens[1].to_owned(),
                    count,
                });
            }
            "assert_inventory" => {
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                if tokens.len() != 3 {
                    return Err(format!(
                        "assert_inventory action requires `<player> <material> <count>`: '{statement}'"
                    ));
                }
                let count = parse_count(tokens[2], "assert_inventory", statement)?;
                actions.push(Action::AssertInventory {
                    player: tokens[0].to_owned(),
                    material: tokens[1].to_owned(),
                    count,
                });
            }
            "assert_entity_count" => {
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                if tokens.len() != 2 && tokens.len() != 3 {
                    return Err(format!(
                        "assert_entity_count action requires `<entity_type> <count> [world]`: '{statement}'"
                    ));
                }
                let count = parse_count(tokens[1], "assert_entity_count", statement)?;
                let world = tokens.get(2).copied().unwrap_or("*");
                actions.push(Action::AssertEntityCount {
                    entity_type: tokens[0].to_owned(),
                    count,
                    world: world.to_owned(),
                });
            }
            "reload" => {
                if !rest.is_empty() {
                    return Err(format!("reload action takes no arguments: '{statement}'"));
                }
                actions.push(Action::Reload);
            }
            "crash_restart" => {
                if !rest.is_empty() {
                    return Err(format!(
                        "crash_restart action takes no arguments: '{statement}'"
                    ));
                }
                actions.push(Action::CrashRestart);
            }
            "assert_msg" => {
                if rest.is_empty() {
                    return Err(format!(
                        "assert_msg action requires `<substring>`: '{statement}'"
                    ));
                }
                actions.push(Action::AssertMessage(rest.to_owned()));
            }
            "assert_no_msg" => {
                if rest.is_empty() {
                    return Err(format!(
                        "assert_no_msg action requires `<substring>`: '{statement}'"
                    ));
                }
                actions.push(Action::AssertNoMessage(rest.to_owned()));
            }
            other => {
                return Err(format!("unknown action keyword '{other}' in '{statement}'"));
            }
        }
    }
    if actions.is_empty() {
        return Err("action script is empty".to_owned());
    }
    Ok(actions)
}

fn single_token<'a>(rest: &'a str, statement: &str) -> Result<&'a str, String> {
    let mut tokens = rest.split_whitespace();
    let Some(token) = tokens.next() else {
        return Err(format!("action is missing an argument: '{statement}'"));
    };
    if tokens.next().is_some() {
        return Err(format!(
            "unexpected extra arguments in action '{statement}'"
        ));
    }
    Ok(token)
}

fn perm_args(rest: &str, keyword: &str, statement: &str) -> Result<(String, String), String> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.len() != 2 {
        return Err(format!(
            "{keyword} action requires `<player> <permission>`: '{statement}'"
        ));
    }
    Ok((tokens[0].to_owned(), tokens[1].to_owned()))
}

fn parse_coordinate(token: &str, statement: &str) -> Result<i32, String> {
    token
        .parse::<i32>()
        .map_err(|_| format!("invalid coordinate '{token}' in action '{statement}'"))
}

fn parse_decimal(token: &str, statement: &str) -> Result<f64, String> {
    let value = token
        .parse::<f64>()
        .map_err(|_| format!("invalid coordinate '{token}' in action '{statement}'"))?;
    if !value.is_finite() {
        return Err(format!(
            "invalid coordinate '{token}' in action '{statement}'"
        ));
    }
    Ok(value)
}

fn parse_count(token: &str, kind: &str, statement: &str) -> Result<u32, String> {
    token
        .parse::<u32>()
        .map_err(|_| format!("invalid {kind} count '{token}' in action '{statement}'"))
}

pub fn detect_plugin_struct(plugin_dir: &Path) -> Result<String, String> {
    let lib_path = plugin_dir.join("src").join("lib.rs");
    let source = fs::read_to_string(&lib_path)
        .map_err(|err| format!("failed to read {}: {err}", lib_path.display()))?;
    detect_plugin_struct_in_source(&source).ok_or_else(|| {
        format!(
            "could not auto-detect a plugin struct in {}; pass --plugin-type <StructName>",
            lib_path.display()
        )
    })
}

pub fn detect_plugin_struct_in_source(source: &str) -> Option<String> {
    let stripped = strip_comments_and_strings(source);
    let tokens: Vec<&str> = stripped
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .filter(|token| !token.is_empty())
        .collect();
    let mut structs: Vec<String> = Vec::new();
    for pair in tokens.windows(2) {
        if pair[0] == "struct" && is_ident(pair[1]) && !structs.iter().any(|s| s == pair[1]) {
            structs.push(pair[1].to_owned());
        }
    }
    let mut impl_targets: Vec<String> = Vec::new();
    for index in 0..tokens.len() {
        if tokens[index] != "impl" {
            continue;
        }
        let Some(for_offset) = tokens[index + 1..].iter().position(|t| *t == "for") else {
            continue;
        };
        if for_offset == 0 {
            continue;
        }
        let trait_tokens = &tokens[index + 1..index + 1 + for_offset];
        let is_plugin = trait_tokens.last() == Some(&"Plugin");
        if !is_plugin {
            continue;
        }
        if let Some(name) = tokens.get(index + 1 + for_offset + 1)
            && is_ident(name)
            && !impl_targets.iter().any(|target| target == name)
        {
            impl_targets.push((*name).to_owned());
        }
    }
    if let Some(target) = impl_targets
        .into_iter()
        .find(|target| structs.contains(target))
    {
        return Some(target);
    }
    let plugin_named: Vec<&String> = structs
        .iter()
        .filter(|name| name.ends_with("Plugin"))
        .collect();
    if plugin_named.len() == 1 {
        return Some(plugin_named[0].clone());
    }
    if structs.len() == 1 {
        return Some(structs[0].clone());
    }
    None
}

fn is_ident(token: &str) -> bool {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn validate_ident(name: &str) -> Result<(), String> {
    if is_ident(name) {
        Ok(())
    } else {
        Err(format!("invalid plugin type name '{name}'"))
    }
}

fn strip_comments_and_strings(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let mut in_string = false;
    while let Some(ch) = chars.next() {
        if in_line_comment {
            if ch == '\n' {
                in_line_comment = false;
                out.push('\n');
            }
            continue;
        }
        if in_block_comment {
            if ch == '*' && chars.peek() == Some(&'/') {
                chars.next();
                in_block_comment = false;
            } else if ch == '\n' {
                out.push('\n');
            }
            continue;
        }
        if in_string {
            if ch == '\\' {
                chars.next();
            } else if ch == '"' {
                in_string = false;
            }
            out.push(' ');
            continue;
        }
        if ch == '/' {
            if chars.peek() == Some(&'/') {
                chars.next();
                in_line_comment = true;
                continue;
            }
            if chars.peek() == Some(&'*') {
                chars.next();
                in_block_comment = true;
                continue;
            }
        }
        if ch == '"' {
            in_string = true;
            out.push(' ');
            continue;
        }
        out.push(ch);
    }
    out
}

pub fn crate_name_from_cargo_toml(content: &str) -> Result<String, String> {
    let parsed: toml::Value =
        toml::from_str(content).map_err(|err| format!("Cargo.toml: invalid TOML: {err}"))?;
    let name = parsed
        .as_table()
        .and_then(|table| table.get("package"))
        .and_then(toml::Value::as_table)
        .and_then(|package| package.get("name"))
        .and_then(toml::Value::as_str)
        .ok_or_else(|| "Cargo.toml: missing [package] name".to_owned())?;
    if name.trim().is_empty() {
        return Err("Cargo.toml: [package] name must not be empty".to_owned());
    }
    Ok(name.to_owned())
}

pub fn sdk_dependency_from_cargo_toml(content: &str, plugin_dir: &Path) -> Result<String, String> {
    let parsed: toml::Value =
        toml::from_str(content).map_err(|err| format!("Cargo.toml: invalid TOML: {err}"))?;
    let dependency = parsed
        .as_table()
        .and_then(|table| table.get("dependencies"))
        .and_then(toml::Value::as_table)
        .and_then(|dependencies| dependencies.get("sunrise-plugin-sdk"))
        .ok_or_else(|| {
            "Cargo.toml: missing sunrise-plugin-sdk dependency in [dependencies]".to_owned()
        })?;
    let mut dependency = dependency.clone();
    if let Some(table) = dependency.as_table_mut()
        && let Some(path) = table.get("path").and_then(toml::Value::as_str)
        && Path::new(path).is_relative()
    {
        let resolved = plugin_dir.join(path).display().to_string();
        table.insert("path".to_owned(), toml::Value::String(resolved));
    }
    Ok(dependency.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{CommandOutcome, SimErrorFrame};

    #[test]
    fn parse_actions_supports_all_verbs_and_optional_slash() {
        let actions = parse_actions(
            "join Alice; cmd Alice /hello there; tick 3; cmd Alice status; quit Alice;",
        )
        .unwrap_or_default();
        assert_eq!(
            actions,
            vec![
                Action::Join("Alice".to_owned()),
                Action::Command {
                    player: "Alice".to_owned(),
                    command: "/hello there".to_owned(),
                },
                Action::Tick(3),
                Action::Command {
                    player: "Alice".to_owned(),
                    command: "status".to_owned(),
                },
                Action::Quit("Alice".to_owned()),
            ]
        );
    }

    #[test]
    fn parse_actions_rejects_malformed_scripts() {
        assert!(parse_actions("").is_err());
        assert!(parse_actions("; ;").is_err());
        assert!(parse_actions("fly Alice").is_err());
        assert!(parse_actions("join").is_err());
        assert!(parse_actions("join Alice Bob").is_err());
        assert!(parse_actions("tick nope").is_err());
        assert!(parse_actions("cmd Alice").is_err());
        assert!(parse_actions("place Alice 1 64 stone").is_err());
        assert!(parse_actions("place Alice x 64 2 stone").is_err());
        assert!(parse_actions("place Alice 1 64 2 stone world extra").is_err());
        assert!(parse_actions("break Alice 1 64").is_err());
        assert!(parse_actions("break Alice x 64 2").is_err());
        assert!(parse_actions("break Alice 1 64 2 world extra").is_err());
        assert!(parse_actions("assert_msg").is_err());
        assert!(parse_actions("assert_msg   ").is_err());
        assert!(parse_actions("quit Alice").is_ok());
    }

    #[test]
    fn parse_actions_supports_console_op_perm_tp_reload_crash_and_assertions() {
        let actions = parse_actions(
            "console_cmd /say hello; op Alice; perm Alice sunrise.admin; \
             tp Alice 1.5 64 -2.25 nether; reload; crash_restart; \
             assert_block 1 64 -2 stone; assert_no_msg forbidden",
        )
        .unwrap_or_default();
        assert_eq!(
            actions,
            vec![
                Action::ConsoleCommand("/say hello".to_owned()),
                Action::Op("Alice".to_owned()),
                Action::GrantPerm {
                    player: "Alice".to_owned(),
                    permission: "sunrise.admin".to_owned(),
                },
                Action::Teleport {
                    player: "Alice".to_owned(),
                    x: 1.5,
                    y: 64.0,
                    z: -2.25,
                    world: "nether".to_owned(),
                },
                Action::Reload,
                Action::CrashRestart,
                Action::AssertBlock {
                    x: 1,
                    y: 64,
                    z: -2,
                    material: "stone".to_owned(),
                    world: "world".to_owned(),
                },
                Action::AssertNoMessage("forbidden".to_owned()),
            ]
        );
    }

    #[test]
    fn parse_actions_supports_sim_v3_actions() {
        let actions = parse_actions(
            "grant_perm Alice demo.use; perm Bob demo.admin; deny_perm Alice demo.use; \
             assert_perm Alice demo.use true; assert_perm Bob demo.use false; \
             assert_perm Carol demo.use undefined; \
             spawn_entity 1.5 64 -2.5 zombie; spawn_entity 0 70 0 cow nether; \
             open_container Alice 1 65 2 chest; open_container Alice 3 66 4 barrel nether; \
             give_item Alice diamond 3; assert_inventory Alice diamond 3; \
             assert_entity_count zombie 1; assert_entity_count cow 2 nether",
        )
        .unwrap_or_default();
        assert_eq!(
            actions,
            vec![
                Action::GrantPerm {
                    player: "Alice".to_owned(),
                    permission: "demo.use".to_owned(),
                },
                Action::GrantPerm {
                    player: "Bob".to_owned(),
                    permission: "demo.admin".to_owned(),
                },
                Action::DenyPerm {
                    player: "Alice".to_owned(),
                    permission: "demo.use".to_owned(),
                },
                Action::AssertPerm {
                    player: "Alice".to_owned(),
                    permission: "demo.use".to_owned(),
                    expected: PermExpectation::True,
                },
                Action::AssertPerm {
                    player: "Bob".to_owned(),
                    permission: "demo.use".to_owned(),
                    expected: PermExpectation::False,
                },
                Action::AssertPerm {
                    player: "Carol".to_owned(),
                    permission: "demo.use".to_owned(),
                    expected: PermExpectation::Undefined,
                },
                Action::SpawnEntity {
                    x: 1.5,
                    y: 64.0,
                    z: -2.5,
                    entity_type: "zombie".to_owned(),
                    world: "world".to_owned(),
                },
                Action::SpawnEntity {
                    x: 0.0,
                    y: 70.0,
                    z: 0.0,
                    entity_type: "cow".to_owned(),
                    world: "nether".to_owned(),
                },
                Action::OpenContainer {
                    player: "Alice".to_owned(),
                    x: 1,
                    y: 65,
                    z: 2,
                    kind: "chest".to_owned(),
                    world: "world".to_owned(),
                },
                Action::OpenContainer {
                    player: "Alice".to_owned(),
                    x: 3,
                    y: 66,
                    z: 4,
                    kind: "barrel".to_owned(),
                    world: "nether".to_owned(),
                },
                Action::GiveItem {
                    player: "Alice".to_owned(),
                    material: "diamond".to_owned(),
                    count: 3,
                },
                Action::AssertInventory {
                    player: "Alice".to_owned(),
                    material: "diamond".to_owned(),
                    count: 3,
                },
                Action::AssertEntityCount {
                    entity_type: "zombie".to_owned(),
                    count: 1,
                    world: "*".to_owned(),
                },
                Action::AssertEntityCount {
                    entity_type: "cow".to_owned(),
                    count: 2,
                    world: "nether".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn parse_actions_rejects_malformed_new_actions() {
        assert!(parse_actions("console_cmd").is_err());
        assert!(parse_actions("console_cmd   ").is_err());
        assert!(parse_actions("op").is_err());
        assert!(parse_actions("op Alice Bob").is_err());
        assert!(parse_actions("perm Alice").is_err());
        assert!(parse_actions("perm Alice a b").is_err());
        assert!(parse_actions("tp Alice 1 64").is_err());
        assert!(parse_actions("tp Alice x 64 2").is_err());
        assert!(parse_actions("tp Alice NaN 64 2").is_err());
        assert!(parse_actions("tp Alice 1 64 2 world extra").is_err());
        assert!(parse_actions("assert_block 1 64 stone").is_err());
        assert!(parse_actions("assert_block x 64 2 stone").is_err());
        assert!(parse_actions("assert_block 1 64 2 stone world extra").is_err());
        assert!(parse_actions("reload extra").is_err());
        assert!(parse_actions("crash_restart extra").is_err());
        assert!(parse_actions("assert_no_msg").is_err());
        assert!(parse_actions("assert_no_msg   ").is_err());
    }

    #[test]
    fn parse_actions_rejects_invalid_perm_and_sim_v3_syntax() {
        for script in [
            "grant_perm Alice",
            "grant_perm Alice demo.use extra",
            "deny_perm Alice",
            "deny_perm Alice demo.use extra",
            "assert_perm Alice demo.use",
            "assert_perm Alice demo.use true extra",
            "assert_perm Alice demo.use yes",
            "assert_perm Alice demo.use TRUE",
            "assert_perm Alice",
            "spawn_entity 1 64 zombie",
            "spawn_entity 1 64 2",
            "spawn_entity NaN 64 2 zombie",
            "spawn_entity 1 64 2 zombie world extra",
            "open_container Alice 1 65 2",
            "open_container Alice x 65 2 chest",
            "open_container Alice 1 65 2 chest world extra",
            "give_item Alice diamond",
            "give_item Alice diamond -1",
            "give_item Alice diamond nope",
            "give_item Alice diamond 3 extra",
            "assert_inventory Alice diamond",
            "assert_inventory Alice diamond nope",
            "assert_inventory Alice diamond 3 extra",
            "assert_entity_count zombie",
            "assert_entity_count zombie nope",
            "assert_entity_count zombie 1 world extra",
        ] {
            assert!(parse_actions(script).is_err(), "{script} should fail");
        }
    }

    #[test]
    fn parses_sim_scenario_host_timeout_and_rejects_unknown_fields() {
        let scenario = parse_sim_scenario(
            r#"
plugin_type = "DemoPlugin"
host = "bridge-strict"
timeout_secs = 15
actions = ["console_cmd list", "reload", "crash_restart"]
"#,
        )
        .unwrap_or_else(|err| panic!("scenario should parse: {err}"));
        assert_eq!(scenario.host.as_deref(), Some("bridge-strict"));
        assert_eq!(scenario.timeout_secs, Some(15));

        assert!(parse_sim_scenario("actions = [\"join Alice\"]\nunknown_key = true\n").is_err());
        assert!(parse_sim_scenario("actions = [\"join Alice\"]\nhost = \"bogus\"\n").is_err());
        assert!(parse_sim_scenario("actions = [\"join Alice\"]\ntimeout_secs = 0\n").is_err());
        assert!(
            parse_sim_scenario("actions = [\"join Alice\"]\nhost = \"live\"\ntimeout_secs = 60\n")
                .is_ok()
        );
    }

    #[test]
    fn parses_sim_host_mode_values() {
        assert_eq!(SimHostMode::parse("live"), Ok(SimHostMode::Live));
        assert_eq!(
            SimHostMode::parse("bridge-strict"),
            Ok(SimHostMode::BridgeStrict)
        );
        assert!(SimHostMode::parse("bridge_strict").is_err());
        assert!(SimHostMode::parse("").is_err());
    }

    #[test]
    fn parse_actions_supports_place_break_and_assert_msg() {
        let actions = parse_actions(
            "place Alice 1 64 -2 stone; place Alice 3 70 4 oak_planks nether; \
             break Alice 1 64 -2; break Alice 3 70 4 world; \
             assert_msg Hello World",
        )
        .unwrap_or_default();
        assert_eq!(
            actions,
            vec![
                Action::Place {
                    player: "Alice".to_owned(),
                    x: 1,
                    y: 64,
                    z: -2,
                    material: "stone".to_owned(),
                    world: "world".to_owned(),
                },
                Action::Place {
                    player: "Alice".to_owned(),
                    x: 3,
                    y: 70,
                    z: 4,
                    material: "oak_planks".to_owned(),
                    world: "nether".to_owned(),
                },
                Action::Break {
                    player: "Alice".to_owned(),
                    x: 1,
                    y: 64,
                    z: -2,
                    world: "world".to_owned(),
                },
                Action::Break {
                    player: "Alice".to_owned(),
                    x: 3,
                    y: 70,
                    z: 4,
                    world: "world".to_owned(),
                },
                Action::AssertMessage("Hello World".to_owned()),
            ]
        );
    }

    #[test]
    fn detects_plugin_struct_from_impl_and_names() {
        let source = r#"
            pub struct Helper;
            pub struct FooPlugin { meta: PluginMeta }
            impl Plugin for FooPlugin {
                fn meta(&self) -> &PluginMeta { &self.meta }
            }
        "#;
        assert_eq!(
            detect_plugin_struct_in_source(source),
            Some("FooPlugin".to_owned())
        );
        let source = "// pub struct FakePlugin\npub struct RealPlugin {}\n";
        assert_eq!(
            detect_plugin_struct_in_source(source),
            Some("RealPlugin".to_owned())
        );
        let source = "pub struct FirstPlugin;\npub struct SecondPlugin;\n";
        assert_eq!(detect_plugin_struct_in_source(source), None);
        let source = "pub struct OnlyThing;\nimpl Plugin for OnlyThing {}\n";
        assert_eq!(
            detect_plugin_struct_in_source(source),
            Some("OnlyThing".to_owned())
        );
    }

    #[test]
    fn reads_crate_name_and_sdk_dependency_from_cargo_toml() {
        let cargo = r#"
[package]
name = "my-plugin"
version = "0.1.0"

[dependencies]
sunrise-plugin-sdk = { git = "https://example.invalid/sdk", tag = "v8.2.0" }
"#;
        assert_eq!(
            crate_name_from_cargo_toml(cargo).unwrap_or_default(),
            "my-plugin"
        );
        assert_eq!(
            sdk_dependency_from_cargo_toml(cargo, Path::new("/plugins/my-plugin"))
                .unwrap_or_default(),
            "{ git = \"https://example.invalid/sdk\", tag = \"v8.2.0\" }"
        );
    }

    #[test]
    fn rewrites_relative_sdk_path_dependencies() {
        let cargo = r#"
[package]
name = "path-plugin"

[dependencies]
sunrise-plugin-sdk = { path = "../sdk", version = "8.2.0" }
"#;
        let spec = sdk_dependency_from_cargo_toml(cargo, Path::new("/work/plugins/path-plugin"))
            .unwrap_or_default();
        assert!(spec.contains("path = \"/work/plugins/path-plugin/../sdk\""));
        assert!(spec.contains("version = \"8.2.0\""));
    }

    #[test]
    fn harness_rendering_delegates_to_sim_harness() {
        let cargo = render_harness_cargo_toml(
            "my-plugin",
            "my_plugin",
            Path::new("/work/plugins/my-plugin"),
            "{ git = \"https://example.invalid/sdk\", tag = \"v8.2.0\" }",
        );
        assert!(cargo.contains(
            "my_plugin = { package = \"my-plugin\", path = \"/work/plugins/my-plugin\" }"
        ));
        assert!(cargo.contains(
            "sunrise-plugin-sdk = { git = \"https://example.invalid/sdk\", tag = \"v8.2.0\" }"
        ));
        assert!(cargo.contains("[workspace]"));

        let actions = parse_actions(
            "join Alice; cmd Alice /say hi; place Alice 1 64 2 stone; \
             break Alice 1 64 2; grant_perm Alice sunrise.admin; \
             assert_perm Alice sunrise.admin true; \
             spawn_entity 1.5 64 -2 zombie; tick 2; assert_msg hi there; quit Alice",
        )
        .unwrap_or_default();
        let main = render_harness_main(&HarnessSpec {
            crate_ident: "my_plugin",
            struct_name: "MyPlugin",
            case_name: "basic-case",
            actions: &actions,
            bridge_strict: true,
        });
        assert!(main.starts_with("#![forbid(unsafe_code)]"));
        assert!(main.contains("use my_plugin::MyPlugin;"));
        assert!(main.contains("const CASE_NAME: &str = \"basic-case\";"));
        assert!(main.contains("const BRIDGE_STRICT: bool = true;"));
        assert!(main.contains("&[\"join\", \"Alice\"]"));
        assert!(main.contains("&[\"cmd\", \"Alice\", \"/say hi\"]"));
        assert!(
            main.contains("&[\"place\", \"Alice\", \"1\", \"64\", \"2\", \"stone\", \"world\"]")
        );
        assert!(main.contains("&[\"break\", \"Alice\", \"1\", \"64\", \"2\", \"world\"]"));
        assert!(main.contains("&[\"grant_perm\", \"Alice\", \"sunrise.admin\"]"));
        assert!(main.contains("&[\"assert_perm\", \"Alice\", \"sunrise.admin\", \"true\"]"));
        assert!(
            main.contains("&[\"spawn_entity\", \"1.5\", \"64\", \"-2\", \"zombie\", \"world\"]")
        );
        assert!(main.contains("&[\"tick\", \"2\"]"));
        assert!(main.contains("&[\"assert_msg\", \"hi there\"]"));
        assert!(main.contains("&[\"quit\", \"Alice\"]"));
        assert!(main.contains("bridge_strict_capability_gaps"));
    }

    #[test]
    fn aggregates_case_results() {
        let first = SimCaseResult {
            name: "first".to_owned(),
            enabled: true,
            disabled: true,
            actions_executed: 2,
            ticks_advanced: 3,
            command_results: vec![CommandOutcome {
                player: "Alice".to_owned(),
                command: "/hello".to_owned(),
                ok: true,
                result: "ok".to_owned(),
                messages: vec!["hello".to_owned()],
            }],
            errors: vec!["first error".to_owned()],
            error_frames: vec![SimErrorFrame {
                case: "first".to_owned(),
                action_index: 1,
                action: "assert_msg".to_owned(),
                code: "assertion_failed".to_owned(),
                message: "first error".to_owned(),
                hint: None,
            }],
            bridge_strict_mode: false,
        };
        let second = SimCaseResult {
            name: "second".to_owned(),
            enabled: true,
            disabled: true,
            actions_executed: 1,
            ticks_advanced: 4,
            command_results: vec![],
            errors: vec!["second error".to_owned()],
            error_frames: vec![],
            bridge_strict_mode: true,
        };
        let result = aggregate_case_results(vec![first, second]);
        assert!(result.enabled);
        assert!(result.disabled);
        assert_eq!(result.actions_executed, 3);
        assert_eq!(result.ticks_advanced, 7);
        assert_eq!(result.command_results.len(), 1);
        assert_eq!(result.errors, vec!["first error", "second error"]);
        assert_eq!(result.error_frames.len(), 1);
        assert!(result.bridge_strict_mode);
        assert_eq!(result.cases.len(), 2);
    }

    #[test]
    fn rejects_invalid_plugin_type_names() {
        assert!(validate_ident("GoodPlugin").is_ok());
        assert!(validate_ident("bad-name").is_err());
        assert!(validate_ident("1Bad").is_err());
        assert!(validate_ident("").is_err());
    }

    #[test]
    fn parses_valid_sim_scenario_toml() {
        let scenario = parse_sim_scenario(
            r#"
plugin_type = "DemoPlugin"
actions = [
    "join Alice",
    "cmd Alice /hello there",
    "tick 3",
    "quit Alice",
]
"#,
        )
        .unwrap_or_else(|err| panic!("scenario should parse: {err}"));
        assert_eq!(scenario.plugin_type.as_deref(), Some("DemoPlugin"));
        assert_eq!(
            scenario.actions,
            Some(vec![
                "join Alice".to_owned(),
                "cmd Alice /hello there".to_owned(),
                "tick 3".to_owned(),
                "quit Alice".to_owned(),
            ])
        );
        assert!(scenario.cases.is_none());

        let inferred = parse_sim_scenario("actions = [\"join Alice\"]")
            .unwrap_or_else(|err| panic!("scenario without plugin_type should parse: {err}"));
        assert_eq!(inferred.plugin_type, None);
    }

    #[test]
    fn parses_multi_case_sim_scenarios() {
        let scenario = parse_sim_scenario(
            r#"
plugin_type = "DemoPlugin"

[[cases]]
name = "granted"
actions = ["join Alice", "grant_perm Alice demo.use", "assert_perm Alice demo.use true"]

[[cases]]
name = "strict-denied"
host = "bridge-strict"
timeout_secs = 30
actions = ["join Alice", "deny_perm Alice demo.use", "assert_perm Alice demo.use false"]
"#,
        )
        .unwrap_or_else(|err| panic!("multi-case scenario should parse: {err}"));
        assert_eq!(scenario.plugin_type.as_deref(), Some("DemoPlugin"));
        assert!(scenario.actions.is_none());
        let cases = scenario
            .cases
            .clone()
            .unwrap_or_else(|| panic!("cases should exist"));
        assert_eq!(cases.len(), 2);
        assert_eq!(cases[0].name, "granted");
        assert_eq!(cases[0].actions.len(), 3);
        assert_eq!(cases[0].host, None);
        assert_eq!(cases[0].timeout_secs, None);
        assert_eq!(cases[1].name, "strict-denied");
        assert_eq!(cases[1].host.as_deref(), Some("bridge-strict"));
        assert_eq!(cases[1].timeout_secs, Some(30));
    }

    #[test]
    fn rejects_invalid_or_empty_sim_scenario_actions() {
        assert!(parse_sim_scenario("").is_err());
        assert!(parse_sim_scenario("plugin_type = \"DemoPlugin\"").is_err());
        assert!(parse_sim_scenario("actions = []").is_err());
        assert!(parse_sim_scenario("actions = [\"   \"]").is_err());
        assert!(parse_sim_scenario("actions = [\"join Alice\", \"\"]").is_err());
        assert!(parse_sim_scenario("actions = \"join Alice\"").is_err());
        assert!(parse_sim_scenario("actions = [\"join Alice\"\n").is_err());
    }

    #[test]
    fn rejects_invalid_multi_case_sim_scenarios() {
        assert!(
            parse_sim_scenario(
                "actions = [\"join Alice\"]\n\
                 [[cases]]\n\
                 name = \"one\"\n\
                 actions = [\"join Alice\"]\n",
            )
            .is_err()
        );
        assert!(parse_sim_scenario("cases = []\n").is_err());
        assert!(
            parse_sim_scenario(
                "[[cases]]\n\
                 name = \"\"\n\
                 actions = [\"join Alice\"]\n",
            )
            .is_err()
        );
        assert!(
            parse_sim_scenario(
                "[[cases]]\n\
                 name = \"   \"\n\
                 actions = [\"join Alice\"]\n",
            )
            .is_err()
        );
        assert!(
            parse_sim_scenario(
                "[[cases]]\n\
                 name = \"one\"\n\
                 actions = []\n",
            )
            .is_err()
        );
        assert!(
            parse_sim_scenario(
                "[[cases]]\n\
                 name = \"one\"\n\
                 actions = [\"join Alice\", \"\"]\n",
            )
            .is_err()
        );
        assert!(
            parse_sim_scenario(
                "[[cases]]\n\
                 name = \"one\"\n\
                 host = \"bogus\"\n\
                 actions = [\"join Alice\"]\n",
            )
            .is_err()
        );
        assert!(
            parse_sim_scenario(
                "[[cases]]\n\
                 name = \"one\"\n\
                 timeout_secs = 0\n\
                 actions = [\"join Alice\"]\n",
            )
            .is_err()
        );
        assert!(
            parse_sim_scenario(
                "[[cases]]\n\
                 name = \"one\"\n\
                 actions = [\"join Alice\"]\n\
                 unknown_key = true\n",
            )
            .is_err()
        );
    }
}
