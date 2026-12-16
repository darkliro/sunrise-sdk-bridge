//! Renders the temporary bench harness crate that drives a plugin at 20 TPS.

use std::path::Path;

use crate::contracts::{BENCH_TARGET_TPS, BENCH_TICK_CADENCE_MS};

pub const BENCH_OUTPUT_MARKER: &str = "__SUNRISE_BENCH__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BenchHarnessSpec<'a> {
    pub crate_ident: &'a str,
    pub struct_name: &'a str,
    pub ticks: u64,
    pub events_per_tick: u32,
}

pub fn render_bench_cargo_toml(
    crate_name: &str,
    crate_ident: &str,
    plugin_dir: &Path,
    sdk_dependency: &str,
) -> String {
    let path = escape_toml_string(&plugin_dir.display().to_string());
    let package = escape_toml_string(crate_name);
    format!(
        "[package]\n\
name = \"sunrise-plugin-bench-harness\"\n\
version = \"0.1.0\"\n\
edition = \"2024\"\n\
publish = false\n\
\n\
[[bin]]\n\
name = \"bench-harness\"\n\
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

pub fn render_bench_main(spec: &BenchHarnessSpec<'_>) -> String {
    let ticks = spec.ticks.to_string();
    let events_per_tick = spec.events_per_tick.to_string();
    let target_tps = BENCH_TARGET_TPS.to_string();
    let cadence_ms = format!("{BENCH_TICK_CADENCE_MS:?}");
    fill_template(
        HARNESS_TEMPLATE,
        &[
            ("__CRATE__", spec.crate_ident),
            ("__STRUCT__", spec.struct_name),
            ("__TICKS__", &ticks),
            ("__EVENTS_PER_TICK__", &events_per_tick),
            ("__TARGET_TPS__", &target_tps),
            ("__CADENCE_MS__", &cadence_ms),
            ("__OUTPUT_MARKER__", BENCH_OUTPUT_MARKER),
        ],
    )
}

fn fill_template(template: &str, replacements: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(position) = rest.find("__") {
        let (before, after) = rest.split_at(position);
        out.push_str(before);
        if let Some((token, value)) = replacements
            .iter()
            .find(|(token, _)| after.starts_with(token))
        {
            out.push_str(value);
            rest = &after[token.len()..];
        } else {
            out.push_str("__");
            rest = &after[2..];
        }
    }
    out.push_str(rest);
    out
}

const HARNESS_TEMPLATE: &str = r##"#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sunrise_plugin_sdk::events::player::{PlayerCommandPreprocessEvent, PlayerToggleSneakEvent};
use sunrise_plugin_sdk::prelude::*;
use __CRATE__::__STRUCT__;

const TARGET_TPS: u32 = __TARGET_TPS__;
const CADENCE_MS: f64 = __CADENCE_MS__;
const TICKS: u64 = __TICKS__;
const EVENTS_PER_TICK: u32 = __EVENTS_PER_TICK__;

#[derive(Clone, Default)]
struct BenchPermissionProvider {
    overrides: Arc<Mutex<BTreeMap<(PlayerId, String), Tristate>>>,
}

impl BenchPermissionProvider {
    fn grant(&self, player: PlayerId, node: &str) {
        let mut overrides = self
            .overrides
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        overrides.insert((player, node.to_owned()), Tristate::True);
    }
}

impl PermissionProvider for BenchPermissionProvider {
    fn check_permission(&self, player: PlayerId, node: &str) -> Tristate {
        let overrides = self
            .overrides
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        overrides
            .get(&(player, node.to_owned()))
            .copied()
            .unwrap_or(Tristate::Undefined)
    }
}

fn grant_spec_permissions(
    permissions: &BenchPermissionProvider,
    player: PlayerId,
    spec: &CommandSpec,
) {
    if let Some(permission) = &spec.permission {
        permissions.grant(player, permission);
    }
    for subcommand in &spec.subcommands {
        grant_spec_permissions(permissions, player, subcommand);
    }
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
            ch if ch.is_control() => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let rank = (p / 100.0) * (sorted.len() - 1) as f64;
    let lower = rank.floor() as usize;
    let upper = rank.ceil() as usize;
    if lower == upper {
        sorted[lower]
    } else {
        let weight = rank - lower as f64;
        sorted[lower] * (1.0 - weight) + sorted[upper] * weight
    }
}

fn vm_hwm_mib() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let kib: f64 = rest.split_whitespace().next()?.parse().ok()?;
            if kib.is_finite() && kib >= 0.0 {
                return Some(kib / 1024.0);
            }
            return None;
        }
    }
    None
}

fn print_result(
    plugin_name: &str,
    samples: &[f64],
    events_dispatched: u64,
    commands_dispatched: u64,
    dropped: u64,
    errors: &[String],
) {
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p50 = percentile(&sorted, 50.0);
    let p95 = percentile(&sorted, 95.0);
    let p99 = percentile(&sorted, 99.0);
    let max = sorted.last().copied().unwrap_or(0.0);
    let vm_hwm = match vm_hwm_mib() {
        Some(value) => format!("{value:.6}"),
        None => "null".to_owned(),
    };
    let rendered_errors: Vec<String> = errors
        .iter()
        .map(|error| format!("\"{}\"", json_escape(error)))
        .collect();
    println!(
        "__OUTPUT_MARKER__{{\"plugin_name\":\"{}\",\"target_tps\":{TARGET_TPS},\"cadence_ms\":{CADENCE_MS},\"mspt_p50_ms\":{:.6},\"mspt_p95_ms\":{:.6},\"mspt_p99_ms\":{:.6},\"mspt_max_ms\":{:.6},\"vm_hwm_mib\":{},\"events_dispatched\":{events_dispatched},\"commands_dispatched\":{commands_dispatched},\"dropped\":{dropped},\"errors\":[{}]}}",
        json_escape(plugin_name),
        p50,
        p95,
        p99,
        max,
        vm_hwm,
        rendered_errors.join(",")
    );
}

fn main() {
    let mut errors: Vec<String> = Vec::new();
    let data_dir = std::env::current_dir()
        .map(|dir| dir.join("bench-data"))
        .unwrap_or_else(|_| std::path::PathBuf::from("bench-data"));
    if let Err(err) = std::fs::create_dir_all(&data_dir) {
        errors.push(format!("failed to create bench data directory: {err}"));
    }
    let mut host = LiveServerHost::new();
    host.server_mut().set_data_dir(data_dir);
    let permissions = BenchPermissionProvider::default();
    host.server_mut()
        .set_permission_provider(Box::new(permissions.clone()));
    let mut manager = PluginManager::new();
    let plugin = __STRUCT__::default();
    let plugin_name = plugin.meta().name.clone();
    if let Err(err) = manager.register(Box::new(plugin)) {
        errors.push(format!("register failed: {err}"));
    }

    let world_id = match WorldId::new("overworld") {
        Ok(world_id) => {
            host.server_mut().add_world(MockWorld::new(world_id.clone()));
            Some(world_id)
        }
        Err(err) => {
            errors.push(format!("failed to create overworld: {err}"));
            None
        }
    };

    let player_id = PlayerId::new(1);
    let player_name = "BenchPlayer";
    let mut samples: Vec<f64> = Vec::new();
    let mut events_dispatched: u64 = 0;
    let mut commands_dispatched: u64 = 0;
    let mut dropped: u64 = 0;
    let mut enabled = false;

    if let Some(world_id) = world_id {
        let location = Location::at(world_id.clone(), 0.0, 64.0, 0.0);
        host.server_mut()
            .add_player(MockPlayer::new(player_id, player_name, location.clone()));

        let mut join_event = PlayerJoinEvent {
            player: player_id,
            join_message: None,
        };
        if let Err(err) = dispatch_event_observe(&mut host, &mut join_event) {
            errors.push(format!("PlayerJoinEvent failed: {err}"));
        }

        match manager.enable_plugin(&plugin_name, &mut host) {
            Ok(()) => enabled = true,
            Err(err) => errors.push(format!("enable failed: {err}")),
        }

        let specs = host.commands().registered_specs();
        let mut command_names: Vec<String> = Vec::new();
        for spec in &specs {
            grant_spec_permissions(&permissions, player_id, spec);
            command_names.push(spec.name.clone());
        }

        let bench_block = match MaterialId::parse("stone") {
            Ok(material) => BlockState::new(material),
            Err(err) => {
                errors.push(format!("invalid bench block material: {err}"));
                BlockState::air()
            }
        };
        let actor = CommandActor::player(PlayerRef::new(player_id, player_name), None);
        let mut now: u64 = 0;
        let mut command_cursor: usize = 0;
        let origin = Instant::now();

        for tick_index in 0..TICKS {
            let slot = origin + Duration::from_secs_f64(CADENCE_MS / 1000.0 * tick_index as f64);
            let current = Instant::now();
            if slot > current {
                std::thread::sleep(slot - current);
            }

            let tick_start = Instant::now();
            host.advance_folia(1);
            now += 1;
            host.tick_scheduler(now);

            for _ in 0..EVENTS_PER_TICK {
                let result = match events_dispatched % 4 {
                    0 => {
                        let mut event = PlayerMoveEvent {
                            player: player_id,
                            from: location.clone(),
                            to: Location::at(world_id.clone(), 0.1, 64.0, 0.1),
                            cancelled: false,
                        };
                        dispatch_event(&mut host, &mut event)
                    }
                    1 => {
                        let mut event = PlayerCommandPreprocessEvent {
                            player: player_id,
                            message: "/bench".to_owned(),
                            cancelled: false,
                        };
                        dispatch_event(&mut host, &mut event)
                    }
                    2 => {
                        let mut event = PlayerToggleSneakEvent {
                            player: player_id,
                            is_sneaking: events_dispatched % 2 == 0,
                            cancelled: false,
                        };
                        dispatch_event(&mut host, &mut event)
                    }
                    _ => {
                        let mut event = BlockPlaceEvent {
                            pos: BlockPos::new((events_dispatched % 16) as i32, 64, 0),
                            world: world_id.clone(),
                            block: bench_block.clone(),
                            replaced_state: BlockState::air(),
                            player: player_id,
                            hand: EquipmentSlot::Hand,
                            cancelled: false,
                        };
                        dispatch_event(&mut host, &mut event)
                    }
                };
                if let Err(err) = result {
                    errors.push(format!("event dispatch failed at tick {now}: {err}"));
                }
                events_dispatched += 1;
            }

            if !command_names.is_empty() {
                let command = command_names[command_cursor % command_names.len()].clone();
                command_cursor += 1;
                let mut sink = VecMessageSink::new();
                let dispatcher = std::mem::take(host.commands_mut());
                let outcome =
                    dispatcher.dispatch(&actor, &mut host, &format!("/{command}"), &mut sink);
                *host.commands_mut() = dispatcher;
                match outcome {
                    Ok(CommandResult::Ok(_)) => {}
                    Ok(CommandResult::Denied(message)) => errors.push(format!(
                        "command '/{command}' denied at tick {now}: {message}"
                    )),
                    Ok(CommandResult::Usage(message)) => errors.push(format!(
                        "command '/{command}' returned usage at tick {now}: {message}"
                    )),
                    Ok(CommandResult::Error(message)) => errors.push(format!(
                        "command '/{command}' failed at tick {now}: {message}"
                    )),
                    Ok(_) => errors.push(format!(
                        "command '/{command}' returned an unexpected result at tick {now}"
                    )),
                    Err(err) => errors.push(format!(
                        "command '/{command}' dispatch failed at tick {now}: {err}"
                    )),
                }
                commands_dispatched += 1;
            }

            let elapsed_ms = tick_start.elapsed().as_secs_f64() * 1000.0;
            samples.push(elapsed_ms);
            if elapsed_ms > CADENCE_MS {
                dropped += 1;
            }
        }

        if enabled {
            if let Err(err) = manager.disable_plugin(&plugin_name, &mut host) {
                errors.push(format!("disable failed: {err}"));
            }
        }
    }

    print_result(
        &plugin_name,
        &samples,
        events_dispatched,
        commands_dispatched,
        dropped,
        &errors,
    );
}
"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn render(ticks: u64, events_per_tick: u32) -> String {
        render_bench_main(&BenchHarnessSpec {
            crate_ident: "demo_plugin",
            struct_name: "DemoPlugin",
            ticks,
            events_per_tick,
        })
    }

    #[test]
    fn renders_bench_cargo_manifest_with_escaped_paths() {
        let manifest = render_bench_cargo_toml(
            "my-plugin",
            "my_plugin",
            Path::new("/tmp/plugin \"dir\""),
            "{ path = \"/tmp/sdk\" }",
        );
        assert!(manifest.contains("name = \"sunrise-plugin-bench-harness\""));
        assert!(manifest.contains("name = \"bench-harness\""));
        assert!(manifest.contains("path = \"src/main.rs\""));
        assert!(manifest.contains("[workspace]"));
        assert!(manifest.contains(
            "my_plugin = { package = \"my-plugin\", path = \"/tmp/plugin \\\"dir\\\"\" }"
        ));
        assert!(manifest.contains("sunrise-plugin-sdk = { path = \"/tmp/sdk\" }"));
    }

    #[test]
    fn rendered_harness_contains_tick_constants_and_marker() {
        let source = render(250, 32);
        assert!(source.starts_with("#![forbid(unsafe_code)]"));
        assert!(source.contains("use demo_plugin::DemoPlugin;"));
        assert!(source.contains("const TARGET_TPS: u32 = 20;"));
        assert!(source.contains("const CADENCE_MS: f64 = 50.0;"));
        assert!(source.contains("const TICKS: u64 = 250;"));
        assert!(source.contains("const EVENTS_PER_TICK: u32 = 32;"));
        assert!(source.contains("\"__SUNRISE_BENCH__"));
        assert!(source.contains("\\\"vm_hwm_mib\\\":"));
        assert!(!source.contains("__CRATE__"));
        assert!(!source.contains("__STRUCT__"));
        assert!(!source.contains("__TICKS__"));
        assert!(!source.contains("__EVENTS_PER_TICK__"));
        assert!(!source.contains("__TARGET_TPS__"));
        assert!(!source.contains("__CADENCE_MS__"));
        assert!(!source.contains("__OUTPUT_MARKER__"));
    }

    #[test]
    fn rendered_harness_boots_host_cycles_real_events_and_commands() {
        let source = render(200, 16);
        assert!(source.contains("LiveServerHost::new()"));
        assert!(source.contains("PluginManager::new()"));
        assert!(source.contains("MockWorld::new(world_id.clone())"));
        assert!(source.contains("MockPlayer::new(player_id, player_name, location.clone())"));
        assert!(source.contains("PlayerJoinEvent"));
        assert!(source.contains("enable_plugin(&plugin_name, &mut host)"));
        assert!(source.contains("grant_spec_permissions(&permissions, player_id, spec)"));
        assert!(source.contains("\"BenchPlayer\""));
        assert!(source.contains("host.advance_folia(1);"));
        assert!(source.contains("host.tick_scheduler(now);"));
        assert!(source.contains("PlayerMoveEvent"));
        assert!(source.contains("PlayerCommandPreprocessEvent"));
        assert!(source.contains("PlayerToggleSneakEvent"));
        assert!(source.contains("BlockPlaceEvent"));
        assert!(source.contains("events_dispatched % 4"));
        assert!(source.contains("command_names[command_cursor % command_names.len()]"));
        assert!(source.contains("commands_dispatched += 1;"));
        assert!(source.contains("if elapsed_ms > CADENCE_MS {"));
        assert!(source.contains("dropped += 1;"));
    }

    #[test]
    fn rendered_harness_reads_vm_hwm_and_computes_percentiles() {
        let source = render(200, 16);
        assert!(source.contains("\"/proc/self/status\""));
        assert!(source.contains("\"VmHWM:\""));
        assert!(source.contains("fn percentile(sorted: &[f64], p: f64) -> f64"));
        assert!(source.contains("percentile(&sorted, 50.0)"));
        assert!(source.contains("percentile(&sorted, 95.0)"));
        assert!(source.contains("percentile(&sorted, 99.0)"));
        assert!(source.contains("\\\"mspt_p50_ms\\\":"));
        assert!(source.contains("\\\"mspt_p95_ms\\\":"));
        assert!(source.contains("\\\"mspt_p99_ms\\\":"));
        assert!(source.contains("\\\"mspt_max_ms\\\":"));
        assert!(source.contains("\\\"events_dispatched\\\":"));
        assert!(source.contains("\\\"commands_dispatched\\\":"));
        assert!(source.contains("\\\"dropped\\\":"));
        assert!(source.contains("\\\"errors\\\":"));
        assert!(source.contains("fn json_escape(value: &str) -> String"));
    }

    #[test]
    fn escapes_plugin_name_and_errors_in_output() {
        let source = render(1, 1);
        assert!(source.contains("json_escape(plugin_name)"));
        assert!(source.contains("json_escape(error)"));
    }
}
