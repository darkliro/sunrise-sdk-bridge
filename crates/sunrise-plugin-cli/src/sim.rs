//! Generates and runs a temporary harness crate that boots a plugin in an in-process host.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

const DEFAULT_ACTIONS: &str = "join TestPlayer; tick 5; quit TestPlayer";
const DEFAULT_TIMEOUT_SECS: u64 = 60;
const OUTPUT_MARKER: &str = "__SUNRISE_SIM__";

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

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Join(String),
    Command {
        player: String,
        command: String,
    },
    ConsoleCommand(String),
    Op(String),
    Perm {
        player: String,
        permission: String,
    },
    Teleport {
        player: String,
        x: f64,
        y: f64,
        z: f64,
        world: String,
    },
    Place {
        player: String,
        x: i32,
        y: i32,
        z: i32,
        material: String,
        world: String,
    },
    Break {
        player: String,
        x: i32,
        y: i32,
        z: i32,
        world: String,
    },
    AssertBlock {
        x: i32,
        y: i32,
        z: i32,
        material: String,
        world: String,
    },
    Tick(u64),
    Reload,
    CrashRestart,
    AssertMessage(String),
    AssertNoMessage(String),
    Quit(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub player: String,
    pub command: String,
    pub ok: bool,
    pub result: String,
    pub messages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimResult {
    pub enabled: bool,
    pub disabled: bool,
    pub actions_executed: usize,
    pub ticks_advanced: u64,
    pub command_results: Vec<CommandOutcome>,
    pub errors: Vec<String>,
    #[serde(default)]
    pub bridge_strict_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimScenario {
    pub plugin_type: Option<String>,
    pub actions: Vec<String>,
    pub host: Option<String>,
    pub timeout_secs: Option<u64>,
}

pub fn parse_sim_scenario(content: &str) -> Result<SimScenario, String> {
    let scenario: SimScenario =
        toml::from_str(content).map_err(|err| format!("invalid sim scenario TOML: {err}"))?;
    if scenario.actions.is_empty() {
        return Err("sim scenario must define at least one action".to_owned());
    }
    if scenario
        .actions
        .iter()
        .any(|action| action.trim().is_empty())
    {
        return Err("sim scenario actions must not be empty".to_owned());
    }
    if let Some(host) = scenario.host.as_deref() {
        SimHostMode::parse(host)?;
    }
    if scenario.timeout_secs == Some(0) {
        return Err("sim scenario timeout_secs must be greater than 0".to_owned());
    }
    Ok(scenario)
}

pub fn run_sim_scenario(plugin_dir: &Path, scenario_path: &Path) -> Result<SimResult, String> {
    let content = fs::read_to_string(scenario_path)
        .map_err(|err| format!("failed to read {}: {err}", scenario_path.display()))?;
    let scenario = parse_sim_scenario(&content)?;
    let script = scenario.actions.join("; ");
    let host_mode = match scenario.host.as_deref() {
        Some(host) => SimHostMode::parse(host)?,
        None => SimHostMode::Live,
    };
    let timeout_secs = scenario.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
    sim_plugin_with_options(
        plugin_dir,
        scenario.plugin_type.as_deref(),
        Some(&script),
        host_mode,
        timeout_secs,
    )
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

    let script = actions.unwrap_or(DEFAULT_ACTIONS);
    let parsed = parse_actions(script)?;

    let harness = TempDir::new()?;
    fs::create_dir_all(harness.path().join("src"))
        .map_err(|err| format!("failed to create harness src: {err}"))?;
    let cargo = render_harness_cargo_toml(&crate_name, &crate_ident, &plugin_dir, &sdk_dependency);
    let main_rs = render_harness_main_with_host(&crate_ident, &struct_name, &parsed, host_mode);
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
    let mut result = serde_json::from_str::<SimResult>(json_line)
        .map_err(|err| format!("failed to parse sim harness output: {err}"))?;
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
            "perm" => {
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                if tokens.len() != 2 {
                    return Err(format!(
                        "perm action requires `<player> <permission>`: '{statement}'"
                    ));
                }
                actions.push(Action::Perm {
                    player: tokens[0].to_owned(),
                    permission: tokens[1].to_owned(),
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

pub fn render_harness_cargo_toml(
    crate_name: &str,
    crate_ident: &str,
    plugin_dir: &Path,
    sdk_dependency: &str,
) -> String {
    let path = escape_toml_string(&plugin_dir.display().to_string());
    let package = escape_toml_string(crate_name);
    format!(
        "[package]\n\
name = \"sunrise-plugin-sim-harness\"\n\
version = \"0.1.0\"\n\
edition = \"2024\"\n\
publish = false\n\
\n\
[[bin]]\n\
name = \"sim-harness\"\n\
path = \"src/main.rs\"\n\
\n\
[workspace]\n\
\n\
[dependencies]\n\
{crate_ident} = {{ package = \"{package}\", path = \"{path}\" }}\n\
sunrise-plugin-sdk = {sdk_dependency}\n"
    )
}

fn escape_toml_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(test)]
pub fn render_harness_main(crate_ident: &str, struct_name: &str, actions: &[Action]) -> String {
    render_harness_main_with_host(crate_ident, struct_name, actions, SimHostMode::Live)
}

pub fn render_harness_main_with_host(
    crate_ident: &str,
    struct_name: &str,
    actions: &[Action],
    host_mode: SimHostMode,
) -> String {
    let mut actions_src = String::new();
    for action in actions {
        let (kind, first, second) = match action {
            Action::Join(player) => ("join", player.clone(), String::new()),
            Action::Command { player, command } => ("cmd", player.clone(), command.clone()),
            Action::ConsoleCommand(command) => ("console_cmd", command.clone(), String::new()),
            Action::Op(player) => ("op", player.clone(), String::new()),
            Action::Perm { player, permission } => ("perm", player.clone(), permission.clone()),
            Action::Teleport {
                player,
                x,
                y,
                z,
                world,
            } => ("tp", player.clone(), format!("{x} {y} {z} {world}")),
            Action::Place {
                player,
                x,
                y,
                z,
                material,
                world,
            } => (
                "place",
                player.clone(),
                format!("{x} {y} {z} {material} {world}"),
            ),
            Action::Break {
                player,
                x,
                y,
                z,
                world,
            } => ("break", player.clone(), format!("{x} {y} {z} {world}")),
            Action::AssertBlock {
                x,
                y,
                z,
                material,
                world,
            } => (
                "assert_block",
                String::new(),
                format!("{x} {y} {z} {material} {world}"),
            ),
            Action::Tick(count) => ("tick", count.to_string(), String::new()),
            Action::Reload => ("reload", String::new(), String::new()),
            Action::CrashRestart => ("crash_restart", String::new(), String::new()),
            Action::AssertMessage(substring) => ("assert_msg", substring.clone(), String::new()),
            Action::AssertNoMessage(substring) => {
                ("assert_no_msg", substring.clone(), String::new())
            }
            Action::Quit(player) => ("quit", player.clone(), String::new()),
        };
        actions_src.push_str("    (");
        actions_src.push_str(&rust_string_literal(kind));
        actions_src.push_str(", ");
        actions_src.push_str(&rust_string_literal(&first));
        actions_src.push_str(", ");
        actions_src.push_str(&rust_string_literal(&second));
        actions_src.push_str("),\n");
    }
    let strict = matches!(host_mode, SimHostMode::BridgeStrict);
    HARNESS_TEMPLATE
        .replace("__CRATE__", crate_ident)
        .replace("__STRUCT__", struct_name)
        .replace("__ACTIONS__", &actions_src)
        .replace("__OUTPUT_MARKER__", OUTPUT_MARKER)
        .replace("__BRIDGE_STRICT__", if strict { "true" } else { "false" })
}

fn rust_string_literal(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            ch if ch.is_control() => out.push_str(&format!("\\u{{{:x}}}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

const HARNESS_TEMPLATE: &str = r#"#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use sunrise_plugin_sdk::prelude::*;
use __CRATE__::__STRUCT__;

const BRIDGE_STRICT: bool = __BRIDGE_STRICT__;

const ACTIONS: &[(&str, &str, &str)] = &[
__ACTIONS__];

#[derive(Clone, Default)]
struct SimPermissionProvider {
    overrides: Arc<Mutex<BTreeMap<(PlayerId, String), bool>>>,
}

impl SimPermissionProvider {
    fn grant(&self, player: PlayerId, node: &str) {
        let mut overrides = self
            .overrides
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        overrides.insert((player, node.to_owned()), true);
    }
}

impl PermissionProvider for SimPermissionProvider {
    fn check_permission(&self, player: PlayerId, node: &str) -> Tristate {
        let overrides = self
            .overrides
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match overrides.get(&(player, node.to_owned())) {
            Some(true) => Tristate::True,
            Some(false) => Tristate::False,
            None => Tristate::True,
        }
    }
}

fn record_capability_gap(gaps: &mut Vec<String>, name: &str, present: bool) {
    if present {
        gaps.push(format!(
            "bridge-strict: host exposes optional capability '{name}' but sunrise-sdk-bridge ActiveBridgeContext returns None"
        ));
    }
}

fn bridge_strict_capability_gaps(host: &mut LiveServerHost) -> Vec<String> {
    let mut gaps = Vec::new();
    record_capability_gap(
        &mut gaps,
        "batch",
        ServerContext::batch_host(host).is_some(),
    );
    record_capability_gap(
        &mut gaps,
        "chunk_world",
        ServerContext::chunk_world_host(host).is_some(),
    );
    record_capability_gap(
        &mut gaps,
        "display",
        ServerContext::display_host(host).is_some(),
    );
    record_capability_gap(
        &mut gaps,
        "inventory_tx",
        ServerContext::inventory_tx_host(host).is_some(),
    );
    record_capability_gap(
        &mut gaps,
        "network",
        ServerContext::network_host(host).is_some(),
    );
    record_capability_gap(
        &mut gaps,
        "custom_entity",
        ServerContext::custom_entity_host(host).is_some(),
    );
    record_capability_gap(
        &mut gaps,
        "effect",
        ServerContext::effect_host(host).is_some(),
    );
    record_capability_gap(
        &mut gaps,
        "hologram",
        ServerContext::hologram_host(host).is_some(),
    );
    record_capability_gap(
        &mut gaps,
        "advancement",
        ServerContext::advancement_host(host).is_some(),
    );
    record_capability_gap(
        &mut gaps,
        "loot",
        ServerContext::loot_host(host).is_some(),
    );
    record_capability_gap(
        &mut gaps,
        "enchantment",
        ServerContext::enchantment_host(host).is_some(),
    );
    gaps
}

fn dispatch_command(
    host: &mut LiveServerHost,
    actor: &CommandActor,
    player_label: &str,
    command: &str,
    errors: &mut Vec<String>,
    captured_messages: &mut Vec<String>,
    command_results: &mut Vec<String>,
) {
    let mut sink = VecMessageSink::new();
    let mut dispatcher = std::mem::take(host.commands_mut());
    let outcome = dispatcher.dispatch(actor, host, command, &mut sink);
    *host.commands_mut() = dispatcher;
    let (ok, result) = match outcome {
        Ok(CommandResult::Ok(message)) => (true, message.unwrap_or_else(|| "ok".to_owned())),
        Ok(CommandResult::Denied(message)) => (false, format!("denied: {message}")),
        Ok(CommandResult::Usage(message)) => (false, format!("usage: {message}")),
        Ok(CommandResult::Error(message)) => (false, format!("error: {message}")),
        Ok(_) => (false, "error: unexpected command result".to_owned()),
        Err(err) => {
            errors.push(format!("cmd '{command}' failed: {err}"));
            (false, err.to_string())
        }
    };
    if !ok {
        errors.push(format!(
            "cmd '{command}' for '{player_label}' failed: {result}"
        ));
    }
    let messages: Vec<String> = sink.messages().to_vec();
    captured_messages.extend(messages.iter().cloned());
    command_results.push(command_entry(player_label, command, ok, &result, &messages));
}

fn json_escape(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{{{:x}}}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out
}

fn command_entry(player: &str, command: &str, ok: bool, result: &str, messages: &[String]) -> String {
    let rendered_messages: Vec<String> = messages
        .iter()
        .map(|message| format!("\"{}\"", json_escape(message)))
        .collect();
    format!(
        "{{\"player\":\"{}\",\"command\":\"{}\",\"ok\":{ok},\"result\":\"{}\",\"messages\":[{}]}}",
        json_escape(player),
        json_escape(command),
        json_escape(result),
        rendered_messages.join(",")
    )
}

fn parse_coord(kind: &str, axis: &str, token: &str) -> Result<i32, String> {
    token
        .parse::<i32>()
        .map_err(|_| format!("invalid {kind} {axis} coordinate '{token}'"))
}

fn parse_place_args(second: &str) -> Result<(BlockPos, String, String), String> {
    let parts: Vec<&str> = second.split_whitespace().collect();
    let [x, y, z, material, world] = parts.as_slice() else {
        return Err(format!("malformed place action '{second}'"));
    };
    let pos = BlockPos::new(
        parse_coord("place", "x", x)?,
        parse_coord("place", "y", y)?,
        parse_coord("place", "z", z)?,
    );
    Ok((pos, (*material).to_owned(), (*world).to_owned()))
}

fn parse_break_args(second: &str) -> Result<(BlockPos, String), String> {
    let parts: Vec<&str> = second.split_whitespace().collect();
    let [x, y, z, world] = parts.as_slice() else {
        return Err(format!("malformed break action '{second}'"));
    };
    let pos = BlockPos::new(
        parse_coord("break", "x", x)?,
        parse_coord("break", "y", y)?,
        parse_coord("break", "z", z)?,
    );
    Ok((pos, (*world).to_owned()))
}

fn parse_decimal(kind: &str, axis: &str, token: &str) -> Result<f64, String> {
    let value = token
        .parse::<f64>()
        .map_err(|_| format!("invalid {kind} {axis} coordinate '{token}'"))?;
    if !value.is_finite() {
        return Err(format!("invalid {kind} {axis} coordinate '{token}'"));
    }
    Ok(value)
}

fn parse_tp_args(second: &str) -> Result<(f64, f64, f64, String), String> {
    let parts: Vec<&str> = second.split_whitespace().collect();
    let [x, y, z, world] = parts.as_slice() else {
        return Err(format!("malformed tp action '{second}'"));
    };
    Ok((
        parse_decimal("tp", "x", x)?,
        parse_decimal("tp", "y", y)?,
        parse_decimal("tp", "z", z)?,
        (*world).to_owned(),
    ))
}

fn parse_assert_block_args(second: &str) -> Result<(BlockPos, String, String), String> {
    let parts: Vec<&str> = second.split_whitespace().collect();
    let [x, y, z, material, world] = parts.as_slice() else {
        return Err(format!("malformed assert_block action '{second}'"));
    };
    let pos = BlockPos::new(
        parse_coord("assert_block", "x", x)?,
        parse_coord("assert_block", "y", y)?,
        parse_coord("assert_block", "z", z)?,
    );
    Ok((pos, (*material).to_owned(), (*world).to_owned()))
}

fn ensure_world(host: &mut LiveServerHost, name: &str) -> Result<WorldId, String> {
    let world_id =
        WorldId::new(name).map_err(|err| format!("invalid world '{name}': {err}"))?;
    if host.server_mut().mock_world(&world_id).is_none() {
        host.server_mut()
            .create_world(&world_id)
            .map_err(|err| format!("failed to create world '{name}': {err}"))?;
    }
    Ok(world_id)
}

fn world_block(
    host: &mut LiveServerHost,
    world_id: &WorldId,
    pos: BlockPos,
) -> Result<BlockState, String> {
    let mut state = BlockState::air();
    let found = host.server_mut().with_world(world_id, &mut |world| {
        state = world.get_block(pos);
    });
    if found {
        Ok(state)
    } else {
        Err(format!("world '{world_id}' is not loaded"))
    }
}

fn set_world_block(
    host: &mut LiveServerHost,
    world_id: &WorldId,
    pos: BlockPos,
    state: BlockState,
) -> Result<(), String> {
    let mut result: Result<(), String> = Ok(());
    let found = host.server_mut().with_world(world_id, &mut |world| {
        if let Err(err) = world.set_block(pos, state.clone()) {
            result = Err(err.to_string());
        }
    });
    if !found {
        return Err(format!("world '{world_id}' is not loaded"));
    }
    result
}

fn capture_player_messages(
    host: &LiveServerHost,
    players: &BTreeMap<String, PlayerId>,
    out: &mut Vec<String>,
) {
    for player_id in players.values() {
        if let Some(player) = host.server().mock_player(*player_id) {
            for component in player.sent_components() {
                out.push(component.to_plain_text());
            }
        }
    }
    for component in host.server().broadcasts() {
        out.push(component.to_plain_text());
    }
}

fn print_summary(
    enabled: bool,
    disabled: bool,
    actions_executed: usize,
    ticks_advanced: u64,
    command_results: &[String],
    errors: &[String],
    bridge_strict_mode: bool,
) {
    let rendered_errors: Vec<String> = errors
        .iter()
        .map(|error| format!("\"{}\"", json_escape(error)))
        .collect();
    println!(
        "__OUTPUT_MARKER__{{\"enabled\":{enabled},\"disabled\":{disabled},\"actions_executed\":{actions_executed},\"ticks_advanced\":{ticks_advanced},\"command_results\":[{}],\"errors\":[{}],\"bridge_strict_mode\":{bridge_strict_mode}}}",
        command_results.join(","),
        rendered_errors.join(",")
    );
}

fn main() {
    let mut enabled = false;
    let mut disabled = false;
    let mut actions_executed: usize = 0;
    let mut ticks_advanced: u64 = 0;
    let mut command_results: Vec<String> = Vec::new();
    let mut captured_messages: Vec<String> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    let data_dir = std::env::current_dir()
        .map(|dir| dir.join("sim-data"))
        .unwrap_or_else(|_| std::path::PathBuf::from("sim-data"));
    if let Err(err) = std::fs::create_dir_all(&data_dir) {
        errors.push(format!("failed to create sim data directory: {err}"));
    }
    let mut host = LiveServerHost::new();
    host.server_mut().set_data_dir(data_dir);
    let permissions = SimPermissionProvider::default();
    host.server_mut()
        .set_permission_provider(Box::new(permissions.clone()));
    let mut manager = PluginManager::new();
    let plugin = __STRUCT__::default();
    let mut plugin_name = plugin.meta().name.clone();

    if let Err(err) = manager.register(Box::new(plugin)) {
        errors.push(format!("register failed: {err}"));
    } else if let Err(err) = manager.enable_plugin(&plugin_name, &mut host) {
        errors.push(format!("enable failed: {err}"));
    } else {
        enabled = true;
        if BRIDGE_STRICT {
            errors.extend(bridge_strict_capability_gaps(&mut host));
        }
        match WorldId::new("overworld") {
            Ok(world_id) => {
                host.server_mut().add_world(MockWorld::new(world_id.clone()));
                let mut players: BTreeMap<String, PlayerId> = BTreeMap::new();
                let mut next_player_id: u128 = 1;
                let mut now: u64 = 0;
                for &(kind, first, second) in ACTIONS {
                    match kind {
                        "join" => {
                            let player_id = PlayerId::new(next_player_id);
                            next_player_id += 1;
                            let location = Location::at(world_id.clone(), 0.0, 64.0, 0.0);
                            host.server_mut()
                                .add_player(MockPlayer::new(player_id, first, location));
                            players.insert(first.to_owned(), player_id);
                            let mut event = PlayerJoinEvent {
                                player: player_id,
                                join_message: None,
                            };
                            if let Err(err) = dispatch_event_observe(&mut host, &mut event) {
                                errors.push(format!("join '{first}' event failed: {err}"));
                            }
                            if let Some(message) = &event.join_message {
                                captured_messages.push(message.to_plain_text());
                            }
                        }
                        "quit" => {
                            capture_player_messages(&host, &players, &mut captured_messages);
                            if let Some(player_id) = players.remove(first) {
                                let mut event = PlayerQuitEvent {
                                    player: player_id,
                                    quit_message: None,
                                };
                                if let Err(err) = dispatch_event_observe(&mut host, &mut event) {
                                    errors.push(format!("quit '{first}' event failed: {err}"));
                                }
                                if let Some(message) = &event.quit_message {
                                    captured_messages.push(message.to_plain_text());
                                }
                            } else {
                                errors.push(format!("quit '{first}': player is not online"));
                            }
                        }
                        "tick" => {
                            let count: u64 = match first.parse() {
                                Ok(value) => value,
                                Err(_) => {
                                    errors.push(format!("invalid tick count '{first}'"));
                                    0
                                }
                            };
                            for _ in 0..count {
                                host.advance_folia(1);
                                now += 1;
                                host.tick_scheduler(now);
                            }
                            ticks_advanced += count;
                        }
                        "cmd" => {
                            let Some(player_id) = players.get(first).copied() else {
                                errors.push(format!(
                                    "cmd for player '{first}': player is not online"
                                ));
                                command_results.push(command_entry(
                                    first,
                                    second,
                                    false,
                                    "player_not_online",
                                    &[],
                                ));
                                actions_executed += 1;
                                continue;
                            };
                            let actor =
                                CommandActor::player(PlayerRef::new(player_id, first), None);
                            dispatch_command(
                                &mut host,
                                &actor,
                                first,
                                second,
                                &mut errors,
                                &mut captured_messages,
                                &mut command_results,
                            );
                        }
                        "console_cmd" => {
                            let actor = CommandActor::console();
                            dispatch_command(
                                &mut host,
                                &actor,
                                actor.name(),
                                first,
                                &mut errors,
                                &mut captured_messages,
                                &mut command_results,
                            );
                        }
                        "op" => {
                            let Some(player_id) = players.get(first).copied() else {
                                errors.push(format!(
                                    "op for player '{first}': player is not online"
                                ));
                                actions_executed += 1;
                                continue;
                            };
                            let applied = host.server_mut().with_player(player_id, &mut |player| {
                                player.set_op(true);
                            });
                            if !applied {
                                errors.push(format!("op for player '{first}' failed"));
                            }
                            host.operators_mut().add(player_id);
                        }
                        "perm" => {
                            let Some(player_id) = players.get(first).copied() else {
                                errors.push(format!(
                                    "perm for player '{first}': player is not online"
                                ));
                                actions_executed += 1;
                                continue;
                            };
                            permissions.grant(player_id, second);
                        }
                        "tp" => {
                            let Some(player_id) = players.get(first).copied() else {
                                errors.push(format!(
                                    "tp for player '{first}': player is not online"
                                ));
                                actions_executed += 1;
                                continue;
                            };
                            let (x, y, z, world_name) = match parse_tp_args(second) {
                                Ok(args) => args,
                                Err(err) => {
                                    errors.push(err);
                                    actions_executed += 1;
                                    continue;
                                }
                            };
                            let world = match ensure_world(&mut host, &world_name) {
                                Ok(world) => world,
                                Err(err) => {
                                    errors.push(err);
                                    actions_executed += 1;
                                    continue;
                                }
                            };
                            let mut teleported = false;
                            let mut tp_error: Option<String> = None;
                            let found =
                                host.server_mut()
                                    .with_player(player_id, &mut |player| {
                                        teleported = true;
                                        if let Err(err) = player.teleport(Location::at(
                                            world.clone(),
                                            x,
                                            y,
                                            z,
                                        )) {
                                            tp_error = Some(err.to_string());
                                        }
                                    });
                            if !found || !teleported {
                                errors.push(format!(
                                    "tp for player '{first}': player is not online"
                                ));
                            } else if let Some(err) = tp_error {
                                errors.push(format!("tp for player '{first}' failed: {err}"));
                            }
                        }
                        "reload" => match manager.disable_plugin(&plugin_name, &mut host) {
                            Ok(()) => match manager.enable_plugin(&plugin_name, &mut host) {
                                Ok(()) => {
                                    enabled = true;
                                    disabled = false;
                                }
                                Err(err) => {
                                    enabled = false;
                                    errors.push(format!("reload enable failed: {err}"));
                                }
                            },
                            Err(err) => {
                                enabled = false;
                                errors.push(format!("reload disable failed: {err}"));
                            }
                        },
                        "crash_restart" => {
                            let previous = std::mem::replace(&mut manager, PluginManager::new());
                            drop(previous);
                            PluginManager::cleanup_plugin(&mut host, &plugin_name);
                            let fresh = __STRUCT__::default();
                            let fresh_name = fresh.meta().name.clone();
                            match manager.register(Box::new(fresh)) {
                                Ok(()) => {
                                    plugin_name = fresh_name;
                                    match manager.enable_plugin(&plugin_name, &mut host) {
                                        Ok(()) => {
                                            enabled = true;
                                            disabled = false;
                                        }
                                        Err(err) => {
                                            enabled = false;
                                            errors.push(format!(
                                                "crash_restart enable failed: {err}"
                                            ));
                                        }
                                    }
                                }
                                Err(err) => {
                                    enabled = false;
                                    errors.push(format!("crash_restart register failed: {err}"));
                                }
                            }
                        }
                        "place" => {
                            let Some(player_id) = players.get(first).copied() else {
                                errors.push(format!(
                                    "place for player '{first}': player is not online"
                                ));
                                actions_executed += 1;
                                continue;
                            };
                            let (pos, material, world_name) = match parse_place_args(second) {
                                Ok(args) => args,
                                Err(err) => {
                                    errors.push(err);
                                    actions_executed += 1;
                                    continue;
                                }
                            };
                            let world = match ensure_world(&mut host, &world_name) {
                                Ok(world) => world,
                                Err(err) => {
                                    errors.push(err);
                                    actions_executed += 1;
                                    continue;
                                }
                            };
                            let material_id = match MaterialId::parse(&material) {
                                Ok(material) => material,
                                Err(err) => {
                                    errors.push(format!(
                                        "invalid material '{material}' for place: {err}"
                                    ));
                                    actions_executed += 1;
                                    continue;
                                }
                            };
                            let replaced_state = match world_block(&mut host, &world, pos) {
                                Ok(state) => state,
                                Err(err) => {
                                    errors.push(format!("place failed: {err}"));
                                    actions_executed += 1;
                                    continue;
                                }
                            };
                            let mut event = BlockPlaceEvent {
                                pos,
                                world: world.clone(),
                                block: BlockState::new(material_id),
                                replaced_state,
                                player: player_id,
                                hand: EquipmentSlot::Hand,
                                cancelled: false,
                            };
                            match dispatch_event(&mut host, &mut event) {
                                Ok(()) => {
                                    if !event.cancelled
                                        && let Err(err) = set_world_block(
                                            &mut host,
                                            &world,
                                            pos,
                                            event.block.clone(),
                                        )
                                    {
                                        errors.push(format!("place set_block failed: {err}"));
                                    }
                                }
                                Err(err) => {
                                    errors.push(format!(
                                        "place at ({}, {}, {}) event failed: {err}",
                                        pos.x, pos.y, pos.z
                                    ));
                                }
                            }
                        }
                        "break" => {
                            let Some(player_id) = players.get(first).copied() else {
                                errors.push(format!(
                                    "break for player '{first}': player is not online"
                                ));
                                actions_executed += 1;
                                continue;
                            };
                            let (pos, world_name) = match parse_break_args(second) {
                                Ok(args) => args,
                                Err(err) => {
                                    errors.push(err);
                                    actions_executed += 1;
                                    continue;
                                }
                            };
                            let world = match ensure_world(&mut host, &world_name) {
                                Ok(world) => world,
                                Err(err) => {
                                    errors.push(err);
                                    actions_executed += 1;
                                    continue;
                                }
                            };
                            let block = match world_block(&mut host, &world, pos) {
                                Ok(state) => state,
                                Err(err) => {
                                    errors.push(format!("break failed: {err}"));
                                    actions_executed += 1;
                                    continue;
                                }
                            };
                            let mut event = BlockBreakEvent {
                                pos,
                                world: world.clone(),
                                block,
                                player: player_id,
                                drop_items: true,
                                exp_to_drop: 0,
                                cancelled: false,
                            };
                            match dispatch_event(&mut host, &mut event) {
                                Ok(()) => {
                                    if !event.cancelled
                                        && let Err(err) = set_world_block(
                                            &mut host,
                                            &world,
                                            pos,
                                            BlockState::air(),
                                        )
                                    {
                                        errors.push(format!("break set_block failed: {err}"));
                                    }
                                }
                                Err(err) => {
                                    errors.push(format!(
                                        "break at ({}, {}, {}) event failed: {err}",
                                        pos.x, pos.y, pos.z
                                    ));
                                }
                            }
                        }
                        "assert_block" => {
                            let (pos, material, world_name) = match parse_assert_block_args(second) {
                                Ok(args) => args,
                                Err(err) => {
                                    errors.push(err);
                                    actions_executed += 1;
                                    continue;
                                }
                            };
                            let world = match ensure_world(&mut host, &world_name) {
                                Ok(world) => world,
                                Err(err) => {
                                    errors.push(err);
                                    actions_executed += 1;
                                    continue;
                                }
                            };
                            let material_id = match MaterialId::parse(&material) {
                                Ok(material) => material,
                                Err(err) => {
                                    errors.push(format!(
                                        "invalid material '{material}' for assert_block: {err}"
                                    ));
                                    actions_executed += 1;
                                    continue;
                                }
                            };
                            let actual = match world_block(&mut host, &world, pos) {
                                Ok(state) => state,
                                Err(err) => {
                                    errors.push(format!("assert_block failed: {err}"));
                                    actions_executed += 1;
                                    continue;
                                }
                            };
                            if actual.material != material_id {
                                errors.push(format!(
                                    "assert_block failed at ({}, {}, {}) in '{world_name}': expected '{material}', found '{}'",
                                    pos.x, pos.y, pos.z, actual.material
                                ));
                            }
                        }
                        "assert_msg" => {
                            capture_player_messages(&host, &players, &mut captured_messages);
                            let needle = first.to_lowercase();
                            let matched = captured_messages
                                .iter()
                                .any(|message| message.to_lowercase().contains(&needle));
                            if !matched {
                                errors.push(format!(
                                    "assert_msg failed: no captured message contains '{first}'"
                                ));
                            }
                        }
                        "assert_no_msg" => {
                            capture_player_messages(&host, &players, &mut captured_messages);
                            let needle = first.to_lowercase();
                            if let Some(message) = captured_messages
                                .iter()
                                .find(|message| message.to_lowercase().contains(&needle))
                            {
                                errors.push(format!(
                                    "assert_no_msg failed: captured message '{message}' contains '{first}'"
                                ));
                            }
                        }
                        other => errors.push(format!("unknown action kind '{other}'")),
                    }
                    actions_executed += 1;
                }
            }
            Err(err) => errors.push(format!("failed to create overworld: {err}")),
        }
    }

    if enabled {
        match manager.disable_plugin(&plugin_name, &mut host) {
            Ok(()) => disabled = true,
            Err(err) => errors.push(format!("disable failed: {err}")),
        }
    }

    print_summary(
        enabled,
        disabled,
        actions_executed,
        ticks_advanced,
        &command_results,
        &errors,
        BRIDGE_STRICT,
    );
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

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
                Action::Perm {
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
sunrise-plugin-sdk = { git = "https://example.invalid/sdk", tag = "v8.1.2" }
"#;
        assert_eq!(
            crate_name_from_cargo_toml(cargo).unwrap_or_default(),
            "my-plugin"
        );
        assert_eq!(
            sdk_dependency_from_cargo_toml(cargo, Path::new("/plugins/my-plugin"))
                .unwrap_or_default(),
            "{ git = \"https://example.invalid/sdk\", tag = \"v8.1.2\" }"
        );
    }

    #[test]
    fn rewrites_relative_sdk_path_dependencies() {
        let cargo = r#"
[package]
name = "path-plugin"

[dependencies]
sunrise-plugin-sdk = { path = "../sdk", version = "8.1.2" }
"#;
        let spec = sdk_dependency_from_cargo_toml(cargo, Path::new("/work/plugins/path-plugin"))
            .unwrap_or_default();
        assert!(spec.contains("path = \"/work/plugins/path-plugin/../sdk\""));
        assert!(spec.contains("version = \"8.1.2\""));
    }

    #[test]
    fn harness_renders_dependencies_boundaries_and_actions() {
        let cargo = render_harness_cargo_toml(
            "my-plugin",
            "my_plugin",
            Path::new("/work/plugins/my-plugin"),
            "{ git = \"https://example.invalid/sdk\", tag = \"v8.1.2\" }",
        );
        assert!(cargo.contains(
            "my_plugin = { package = \"my-plugin\", path = \"/work/plugins/my-plugin\" }"
        ));
        assert!(cargo.contains(
            "sunrise-plugin-sdk = { git = \"https://example.invalid/sdk\", tag = \"v8.1.2\" }"
        ));
        assert!(cargo.contains("[workspace]"));

        let actions = parse_actions(
            "join Alice; cmd Alice /say hi; place Alice 1 64 2 stone; \
             break Alice 1 64 2; tick 2; assert_msg hi there; quit Alice",
        )
        .unwrap_or_default();
        let main = render_harness_main("my_plugin", "MyPlugin", &actions);
        assert!(main.starts_with("#![forbid(unsafe_code)]"));
        assert!(main.contains("use my_plugin::MyPlugin;"));
        assert!(main.contains("(\"join\", \"Alice\", \"\")"));
        assert!(main.contains("(\"cmd\", \"Alice\", \"/say hi\")"));
        assert!(main.contains("(\"place\", \"Alice\", \"1 64 2 stone world\")"));
        assert!(main.contains("(\"break\", \"Alice\", \"1 64 2 world\")"));
        assert!(main.contains("(\"tick\", \"2\", \"\")"));
        assert!(main.contains("(\"assert_msg\", \"hi there\", \"\")"));
        assert!(main.contains("(\"quit\", \"Alice\", \"\")"));
        assert!(main.contains("BlockPlaceEvent {"));
        assert!(main.contains("BlockBreakEvent {"));
        assert!(main.contains("assert_msg failed: no captured message contains"));

        let extra = parse_actions(
            "console_cmd /say hi; op Alice; perm Alice sunrise.admin; \
             tp Alice 1.5 64 -2 nether; reload; crash_restart; \
             assert_block 1 64 -2 stone; assert_no_msg nope",
        )
        .unwrap_or_default();
        let strict_main = render_harness_main_with_host(
            "my_plugin",
            "MyPlugin",
            &extra,
            SimHostMode::BridgeStrict,
        );
        assert!(strict_main.contains("const BRIDGE_STRICT: bool = true;"));
        assert!(strict_main.contains("(\"console_cmd\", \"/say hi\", \"\")"));
        assert!(strict_main.contains("(\"op\", \"Alice\", \"\")"));
        assert!(strict_main.contains("(\"perm\", \"Alice\", \"sunrise.admin\")"));
        assert!(strict_main.contains("(\"tp\", \"Alice\", \"1.5 64 -2 nether\")"));
        assert!(strict_main.contains("(\"reload\", \"\", \"\")"));
        assert!(strict_main.contains("(\"crash_restart\", \"\", \"\")"));
        assert!(strict_main.contains("(\"assert_block\", \"\", \"1 64 -2 stone world\")"));
        assert!(strict_main.contains("(\"assert_no_msg\", \"nope\", \"\")"));
        assert!(strict_main.contains("assert_no_msg failed: captured message"));
        assert!(strict_main.contains("bridge_strict_capability_gaps"));
        assert!(!strict_main.contains("__BRIDGE_STRICT__"));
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
            vec![
                "join Alice".to_owned(),
                "cmd Alice /hello there".to_owned(),
                "tick 3".to_owned(),
                "quit Alice".to_owned(),
            ]
        );

        let inferred = parse_sim_scenario("actions = [\"join Alice\"]")
            .unwrap_or_else(|err| panic!("scenario without plugin_type should parse: {err}"));
        assert_eq!(inferred.plugin_type, None);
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
}
