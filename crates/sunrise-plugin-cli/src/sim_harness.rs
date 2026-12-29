//! Renders the temporary Sim v3 harness crate that boots a plugin in an in-process host.

use std::path::Path;

use crate::contracts::{Action, HarnessSpec, PermExpectation};

pub const OUTPUT_MARKER: &str = "__SUNRISE_SIM__";
pub const CONFORMANCE_OUTPUT_MARKER: &str = "__SUNRISE_CONFORMANCE__";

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

pub fn render_harness_main(spec: &HarnessSpec<'_>) -> String {
    let mut actions_src = String::new();
    for action in spec.actions {
        let fields = action_fields(action);
        actions_src.push_str("    &[");
        for (index, field) in fields.iter().enumerate() {
            if index > 0 {
                actions_src.push_str(", ");
            }
            actions_src.push_str(&rust_string_literal(field));
        }
        actions_src.push_str("],\n");
    }
    let case_literal = rust_string_literal(spec.case_name);
    let strict = if spec.bridge_strict { "true" } else { "false" };
    fill_template(
        HARNESS_TEMPLATE,
        &[
            ("__CRATE__", spec.crate_ident),
            ("__STRUCT__", spec.struct_name),
            ("__CASE__", &case_literal),
            ("__ACTIONS__", &actions_src),
            ("__OUTPUT_MARKER__", OUTPUT_MARKER),
            ("__BRIDGE_STRICT__", strict),
        ],
    )
}

pub fn render_conformance_main(
    crate_ident: &str,
    struct_name: &str,
    expected_services: usize,
    bridge_strict: bool,
) -> String {
    let strict = if bridge_strict { "true" } else { "false" };
    fill_template(
        CONFORMANCE_TEMPLATE,
        &[
            ("__CRATE__", crate_ident),
            ("__STRUCT__", struct_name),
            ("__EXPECTED_SERVICES__", &expected_services.to_string()),
            ("__OUTPUT_MARKER__", CONFORMANCE_OUTPUT_MARKER),
            ("__BRIDGE_STRICT__", strict),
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

fn action_fields(action: &Action) -> Vec<String> {
    let (kind, fields) = match action {
        Action::Join(player) => ("join", vec![player.clone()]),
        Action::Quit(player) => ("quit", vec![player.clone()]),
        Action::Tick(count) => ("tick", vec![count.to_string()]),
        Action::Reload => ("reload", vec![]),
        Action::CrashRestart => ("crash_restart", vec![]),
        Action::Command { player, command } => ("cmd", vec![player.clone(), command.clone()]),
        Action::ConsoleCommand(command) => ("console_cmd", vec![command.clone()]),
        Action::Op(player) => ("op", vec![player.clone()]),
        Action::GrantPerm { player, permission } => {
            ("grant_perm", vec![player.clone(), permission.clone()])
        }
        Action::DenyPerm { player, permission } => {
            ("deny_perm", vec![player.clone(), permission.clone()])
        }
        Action::AssertPerm {
            player,
            permission,
            expected,
        } => (
            "assert_perm",
            vec![
                player.clone(),
                permission.clone(),
                match expected {
                    PermExpectation::True => "true".to_owned(),
                    PermExpectation::False => "false".to_owned(),
                    PermExpectation::Undefined => "undefined".to_owned(),
                },
            ],
        ),
        Action::Teleport {
            player,
            x,
            y,
            z,
            world,
        } => (
            "tp",
            vec![
                player.clone(),
                x.to_string(),
                y.to_string(),
                z.to_string(),
                world.clone(),
            ],
        ),
        Action::Place {
            player,
            x,
            y,
            z,
            material,
            world,
        } => (
            "place",
            vec![
                player.clone(),
                x.to_string(),
                y.to_string(),
                z.to_string(),
                material.clone(),
                world.clone(),
            ],
        ),
        Action::Break {
            player,
            x,
            y,
            z,
            world,
        } => (
            "break",
            vec![
                player.clone(),
                x.to_string(),
                y.to_string(),
                z.to_string(),
                world.clone(),
            ],
        ),
        Action::AssertBlock {
            x,
            y,
            z,
            material,
            world,
        } => (
            "assert_block",
            vec![
                x.to_string(),
                y.to_string(),
                z.to_string(),
                material.clone(),
                world.clone(),
            ],
        ),
        Action::SpawnEntity {
            x,
            y,
            z,
            entity_type,
            world,
        } => (
            "spawn_entity",
            vec![
                x.to_string(),
                y.to_string(),
                z.to_string(),
                entity_type.clone(),
                world.clone(),
            ],
        ),
        Action::OpenContainer {
            player,
            x,
            y,
            z,
            kind,
            world,
        } => (
            "open_container",
            vec![
                player.clone(),
                x.to_string(),
                y.to_string(),
                z.to_string(),
                kind.clone(),
                world.clone(),
            ],
        ),
        Action::GiveItem {
            player,
            material,
            count,
        } => (
            "give_item",
            vec![player.clone(), material.clone(), count.to_string()],
        ),
        Action::AssertInventory {
            player,
            material,
            count,
        } => (
            "assert_inventory",
            vec![player.clone(), material.clone(), count.to_string()],
        ),
        Action::AssertEntityCount {
            entity_type,
            count,
            world,
        } => (
            "assert_entity_count",
            vec![entity_type.clone(), count.to_string(), world.clone()],
        ),
        Action::AssertMessage(substring) => ("assert_msg", vec![substring.clone()]),
        Action::AssertNoMessage(substring) => ("assert_no_msg", vec![substring.clone()]),
    };
    let mut rendered = Vec::with_capacity(fields.len() + 1);
    rendered.push(kind.to_owned());
    rendered.extend(fields);
    rendered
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

const HARNESS_TEMPLATE: &str = r##"#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use sunrise_plugin_sdk::prelude::*;
use __CRATE__::__STRUCT__;

const BRIDGE_STRICT: bool = __BRIDGE_STRICT__;
const CASE_NAME: &str = __CASE__;

const ACTIONS: &[&[&str]] = &[
__ACTIONS__];

#[derive(Clone, Default)]
struct SimPermissionProvider {
    overrides: Arc<Mutex<BTreeMap<(PlayerId, String), Tristate>>>,
}

impl SimPermissionProvider {
    fn set(&self, player: PlayerId, node: &str, state: Tristate) {
        let mut overrides = self
            .overrides
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        overrides.insert((player, node.to_owned()), state);
    }

    fn grant(&self, player: PlayerId, node: &str) {
        self.set(player, node, Tristate::True);
    }

    fn deny(&self, player: PlayerId, node: &str) {
        self.set(player, node, Tristate::False);
    }
}

impl PermissionProvider for SimPermissionProvider {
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

struct SimErrorSink {
    case: String,
    messages: Vec<String>,
    frames: Vec<String>,
}

impl SimErrorSink {
    fn new(case: &str) -> Self {
        Self {
            case: case.to_owned(),
            messages: Vec::new(),
            frames: Vec::new(),
        }
    }

    fn push(
        &mut self,
        action_index: usize,
        action: &str,
        code: &str,
        message: impl Into<String>,
        hint: Option<&str>,
    ) {
        let message = message.into();
        self.frames.push(error_frame(
            &self.case,
            action_index,
            action,
            code,
            &message,
            hint,
        ));
        self.messages.push(message);
    }
}

fn field<'a>(action: &'a [&'a str], index: usize) -> &'a str {
    action.get(index).copied().unwrap_or("")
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
        ServerContext::chunk_world_host(host).is_none(),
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
    errors: &mut SimErrorSink,
    action_index: usize,
    action: &str,
    captured_messages: &mut Vec<String>,
    command_results: &mut Vec<String>,
) {
    let mut sink = VecMessageSink::new();
    let dispatcher = std::mem::take(host.commands_mut());
    let outcome = dispatcher.dispatch(actor, host, command, &mut sink);
    *host.commands_mut() = dispatcher;
    let (ok, result, hint) = match outcome {
        Ok(CommandResult::Ok(message)) => {
            (true, message.unwrap_or_else(|| "ok".to_owned()), None)
        }
        Ok(CommandResult::Denied(message)) => (
            false,
            format!("denied: {message}"),
            Some("grant the command permission node or check argument validation"),
        ),
        Ok(CommandResult::Usage(message)) => (
            false,
            format!("usage: {message}"),
            Some("check the command usage string and arguments"),
        ),
        Ok(CommandResult::Error(message)) => (
            false,
            format!("error: {message}"),
            Some("the plugin command handler returned an error"),
        ),
        Ok(_) => (
            false,
            "error: unexpected command result".to_owned(),
            Some("the command dispatcher returned an unknown result"),
        ),
        Err(err) => (
            false,
            err.to_string(),
            Some("check the command is registered and its arguments are valid"),
        ),
    };
    if !ok {
        errors.push(
            action_index,
            action,
            "command_failed",
            format!("cmd '{command}' for '{player_label}' failed: {result}"),
            hint,
        );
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
            ch if ch.is_control() => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out
}

fn error_frame(
    case: &str,
    action_index: usize,
    action: &str,
    code: &str,
    message: &str,
    hint: Option<&str>,
) -> String {
    let hint_json = match hint {
        Some(hint) => format!("\"{}\"", json_escape(hint)),
        None => "null".to_owned(),
    };
    format!(
        "{{\"case\":\"{}\",\"action_index\":{action_index},\"action\":\"{}\",\"code\":\"{}\",\"message\":\"{}\",\"hint\":{hint_json}}}",
        json_escape(case),
        json_escape(action),
        json_escape(code),
        json_escape(message)
    )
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

fn parse_decimal(kind: &str, axis: &str, token: &str) -> Result<f64, String> {
    let value = token
        .parse::<f64>()
        .map_err(|_| format!("invalid {kind} {axis} coordinate '{token}'"))?;
    if !value.is_finite() {
        return Err(format!("invalid {kind} {axis} coordinate '{token}'"));
    }
    Ok(value)
}

fn parse_inventory_kind(raw: &str) -> Result<InventoryKind, String> {
    let normalized = raw.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "chest" | "single_chest" => Ok(InventoryKind::Chest(3)),
        "large_chest" | "double_chest" => Ok(InventoryKind::Chest(6)),
        "hopper" => Ok(InventoryKind::Hopper),
        "dispenser" => Ok(InventoryKind::Dispenser),
        "dropper" => Ok(InventoryKind::Dropper),
        "furnace" => Ok(InventoryKind::Furnace),
        "blast_furnace" => Ok(InventoryKind::BlastFurnace),
        "smoker" => Ok(InventoryKind::Smoker),
        "anvil" => Ok(InventoryKind::Anvil),
        "workbench" | "crafting_table" => Ok(InventoryKind::Workbench),
        "enchanting" | "enchanting_table" => Ok(InventoryKind::Enchanting),
        "brewing" | "brewing_stand" => Ok(InventoryKind::Brewing),
        "beacon" => Ok(InventoryKind::Beacon),
        "shulker_box" => Ok(InventoryKind::ShulkerBox),
        "barrel" => Ok(InventoryKind::Barrel),
        "loom" => Ok(InventoryKind::Loom),
        "cartography" | "cartography_table" => Ok(InventoryKind::Cartography),
        "grindstone" => Ok(InventoryKind::Grindstone),
        "stonecutter" => Ok(InventoryKind::Stonecutter),
        "smithing" | "smithing_table" => Ok(InventoryKind::Smithing),
        "crafter" => Ok(InventoryKind::Crafter),
        "merchant" => Ok(InventoryKind::Merchant),
        "ender_chest" => Ok(InventoryKind::EnderChest),
        "lectern" => Ok(InventoryKind::Lectern),
        other if other.starts_with("chest:") => {
            let rows = other
                .split_once(':')
                .map(|(_, rows)| rows)
                .unwrap_or_default()
                .parse::<u8>()
                .map_err(|_| format!("invalid container kind '{raw}'"))?;
            if !(1..=6).contains(&rows) {
                return Err(format!("invalid container kind '{raw}': chest rows must be 1..=6"));
            }
            Ok(InventoryKind::Chest(rows))
        }
        _ => Err(format!("invalid container kind '{raw}'")),
    }
}

fn tristate_label(state: Tristate) -> &'static str {
    match state {
        Tristate::True => "true",
        Tristate::False => "false",
        Tristate::Undefined => "undefined",
        _ => "unknown",
    }
}

fn create_mock_world(world_id: WorldId) -> MockWorld {
    let world_name = world_id.to_string();
    let mut world = MockWorld::new(world_id.clone());
    for action in ACTIONS {
        if field(action, 0) != "open_container" || field(action, 6) != world_name {
            continue;
        }
        let (Ok(x), Ok(y), Ok(z)) = (
            parse_coord("open_container", "x", field(action, 2)),
            parse_coord("open_container", "y", field(action, 3)),
            parse_coord("open_container", "z", field(action, 4)),
        ) else {
            continue;
        };
        let Ok(container_kind) = parse_inventory_kind(field(action, 5)) else {
            continue;
        };
        let pos = BlockPos::new(x, y, z);
        world.set_container(
            pos,
            Inventory::new(container_kind).with_holder(InventoryHolder::Block {
                world: world_id.clone(),
                pos,
            }),
        );
    }
    world
}

fn ensure_world(host: &mut LiveServerHost, name: &str) -> Result<WorldId, String> {
    let world_id =
        WorldId::new(name).map_err(|err| format!("invalid world '{name}': {err}"))?;
    if host.server_mut().mock_world(&world_id).is_none() {
        let world = create_mock_world(world_id.clone());
        host.server_mut().add_world(world);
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
    error_frames: &[String],
    bridge_strict_mode: bool,
) {
    let rendered_errors: Vec<String> = errors
        .iter()
        .map(|error| format!("\"{}\"", json_escape(error)))
        .collect();
    println!(
        "__OUTPUT_MARKER__{{\"name\":\"{}\",\"enabled\":{enabled},\"disabled\":{disabled},\"actions_executed\":{actions_executed},\"ticks_advanced\":{ticks_advanced},\"command_results\":[{}],\"errors\":[{}],\"error_frames\":[{}],\"bridge_strict_mode\":{bridge_strict_mode}}}",
        json_escape(CASE_NAME),
        command_results.join(","),
        rendered_errors.join(","),
        error_frames.join(",")
    );
}

fn main() {
    let mut enabled = false;
    let mut disabled = false;
    let mut actions_executed: usize = 0;
    let mut ticks_advanced: u64 = 0;
    let mut command_results: Vec<String> = Vec::new();
    let mut captured_messages: Vec<String> = Vec::new();
    let mut errors = SimErrorSink::new(CASE_NAME);

    let data_dir = std::env::current_dir()
        .map(|dir| dir.join("sim-data"))
        .unwrap_or_else(|_| std::path::PathBuf::from("sim-data"));
    if let Err(err) = std::fs::create_dir_all(&data_dir) {
        errors.push(
            0,
            "setup",
            "data_dir_failed",
            format!("failed to create sim data directory: {err}"),
            Some("ensure the harness working directory is writable"),
        );
    }
    let mut host = LiveServerHost::new();
    host.server_mut().set_data_dir(data_dir);
    let permissions = SimPermissionProvider::default();
    host.server_mut()
        .set_permission_provider(Box::new(permissions.clone()));
    let mut manager = PluginManager::new();
    let plugin = __STRUCT__::default();
    let mut plugin_name = plugin.meta().name.clone();

    let setup_ok = if let Err(err) = manager.register(Box::new(plugin)) {
        errors.push(
            0,
            "setup",
            "register_failed",
            format!("register failed: {err}"),
            Some("check the plugin metadata name and registration"),
        );
        false
    } else if let Err(err) = manager.enable_plugin(&plugin_name, &mut host) {
        errors.push(
            0,
            "setup",
            "enable_failed",
            format!("enable failed: {err}"),
            Some("inspect on_load and on_enable for returned errors or panics"),
        );
        false
    } else {
        enabled = true;
        if BRIDGE_STRICT {
            for gap in bridge_strict_capability_gaps(&mut host) {
                errors.push(
                    0,
                    "bridge_strict",
                    "bridge_strict_gap",
                    gap,
                    Some(
                        "wire the optional capability through ActiveBridgeContext or run live host mode",
                    ),
                );
            }
        }
        true
    };

    if setup_ok {
        match WorldId::new("overworld") {
            Ok(world_id) => {
                host.server_mut()
                    .add_world(create_mock_world(world_id.clone()));
                let mut players: BTreeMap<String, PlayerId> = BTreeMap::new();
                let mut next_player_id: u128 = 1;
                let mut now: u64 = 0;
                for (action_index, action) in ACTIONS.iter().enumerate() {
                    actions_executed += 1;
                    let kind = field(action, 0);
                    match kind {
                        "join" => {
                            let player = field(action, 1);
                            let player_id = PlayerId::new(next_player_id);
                            next_player_id += 1;
                            let location = Location::at(world_id.clone(), 0.0, 64.0, 0.0);
                            host.server_mut()
                                .add_player(MockPlayer::new(player_id, player, location));
                            players.insert(player.to_owned(), player_id);
                            let mut event = PlayerJoinEvent {
                                player: player_id,
                                join_message: None,
                            };
                            if let Err(err) = dispatch_event_observe(&mut host, &mut event) {
                                errors.push(
                                    action_index,
                                    kind,
                                    "event_failed",
                                    format!("join '{player}' event failed: {err}"),
                                    Some("check PlayerJoinEvent listeners for panics or errors"),
                                );
                            }
                            if let Some(message) = &event.join_message {
                                captured_messages.push(message.to_plain_text());
                            }
                        }
                        "quit" => {
                            let player = field(action, 1);
                            capture_player_messages(&host, &players, &mut captured_messages);
                            if let Some(player_id) = players.remove(player) {
                                let mut event = PlayerQuitEvent {
                                    player: player_id,
                                    quit_message: None,
                                };
                                if let Err(err) = dispatch_event_observe(&mut host, &mut event) {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "event_failed",
                                        format!("quit '{player}' event failed: {err}"),
                                        Some("check PlayerQuitEvent listeners for panics or errors"),
                                    );
                                }
                                if let Some(message) = &event.quit_message {
                                    captured_messages.push(message.to_plain_text());
                                }
                            } else {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!("quit '{player}': player is not online"),
                                    Some("join the player before quitting"),
                                );
                            }
                        }
                        "tick" => {
                            let count_raw = field(action, 1);
                            let count: u64 = match count_raw.parse() {
                                Ok(value) => value,
                                Err(_) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_argument",
                                        format!("invalid tick count '{count_raw}'"),
                                        Some("use a non-negative integer tick count"),
                                    );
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
                        "reload" => match manager.disable_plugin(&plugin_name, &mut host) {
                            Ok(()) => match manager.enable_plugin(&plugin_name, &mut host) {
                                Ok(()) => {
                                    enabled = true;
                                    disabled = false;
                                }
                                Err(err) => {
                                    enabled = false;
                                    errors.push(
                                        action_index,
                                        kind,
                                        "reload_failed",
                                        format!("reload enable failed: {err}"),
                                        Some("inspect on_enable after teardown"),
                                    );
                                }
                            },
                            Err(err) => {
                                enabled = false;
                                errors.push(
                                    action_index,
                                    kind,
                                    "reload_failed",
                                    format!("reload disable failed: {err}"),
                                    Some("inspect on_disable for returned errors or panics"),
                                );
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
                                            errors.push(
                                                action_index,
                                                kind,
                                                "crash_restart_failed",
                                                format!(
                                                    "crash_restart enable failed: {err}"
                                                ),
                                                Some("inspect on_enable on a fresh plugin instance"),
                                            );
                                        }
                                    }
                                }
                                Err(err) => {
                                    enabled = false;
                                    errors.push(
                                        action_index,
                                        kind,
                                        "crash_restart_failed",
                                        format!("crash_restart register failed: {err}"),
                                        Some("check the fresh plugin instance metadata"),
                                    );
                                }
                            }
                        }
                        "cmd" => {
                            let player = field(action, 1);
                            let command = field(action, 2);
                            let Some(player_id) = players.get(player).copied() else {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!("cmd for player '{player}': player is not online"),
                                    Some("join the player before sending a command"),
                                );
                                command_results.push(command_entry(
                                    player,
                                    command,
                                    false,
                                    "player_not_online",
                                    &[],
                                ));
                                continue;
                            };
                            let actor =
                                CommandActor::player(PlayerRef::new(player_id, player), None);
                            dispatch_command(
                                &mut host,
                                &actor,
                                player,
                                command,
                                &mut errors,
                                action_index,
                                kind,
                                &mut captured_messages,
                                &mut command_results,
                            );
                        }
                        "console_cmd" => {
                            let command = field(action, 1);
                            let actor = CommandActor::console();
                            dispatch_command(
                                &mut host,
                                &actor,
                                actor.name(),
                                command,
                                &mut errors,
                                action_index,
                                kind,
                                &mut captured_messages,
                                &mut command_results,
                            );
                        }
                        "op" => {
                            let player = field(action, 1);
                            let Some(player_id) = players.get(player).copied() else {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!("op for player '{player}': player is not online"),
                                    Some("join the player before granting op"),
                                );
                                continue;
                            };
                            let applied =
                                host.server_mut().with_player(player_id, &mut |player_view| {
                                    player_view.set_op(true);
                                });
                            if !applied {
                                errors.push(
                                    action_index,
                                    kind,
                                    "action_failed",
                                    format!("op for player '{player}' failed"),
                                    Some("check the player is still online"),
                                );
                            }
                            // Op level only; permission nodes stay fail-closed.
                            host.operators_mut().add(player_id);
                        }
                        "grant_perm" => {
                            let player = field(action, 1);
                            let permission = field(action, 2);
                            let Some(player_id) = players.get(player).copied() else {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!(
                                        "grant_perm for player '{player}': player is not online"
                                    ),
                                    Some("join the player before granting permissions"),
                                );
                                continue;
                            };
                            permissions.grant(player_id, permission);
                        }
                        "deny_perm" => {
                            let player = field(action, 1);
                            let permission = field(action, 2);
                            let Some(player_id) = players.get(player).copied() else {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!(
                                        "deny_perm for player '{player}': player is not online"
                                    ),
                                    Some("join the player before denying permissions"),
                                );
                                continue;
                            };
                            permissions.deny(player_id, permission);
                        }
                        "assert_perm" => {
                            let player = field(action, 1);
                            let permission = field(action, 2);
                            let expected = match field(action, 3) {
                                "true" => Tristate::True,
                                "false" => Tristate::False,
                                "undefined" => Tristate::Undefined,
                                other => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_argument",
                                        format!(
                                            "invalid expected permission state '{other}' for assert_perm"
                                        ),
                                        Some("expected true, false, or undefined"),
                                    );
                                    continue;
                                }
                            };
                            let Some(player_id) = players.get(player).copied() else {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!(
                                        "assert_perm for player '{player}': player is not online"
                                    ),
                                    Some("join the player before checking permissions"),
                                );
                                continue;
                            };
                            let actual = permissions.check_permission(player_id, permission);
                            if actual != expected {
                                errors.push(
                                    action_index,
                                    kind,
                                    "assert_perm_failed",
                                    format!(
                                        "assert_perm failed for player '{player}' node '{permission}': expected {}, got {}",
                                        tristate_label(expected),
                                        tristate_label(actual)
                                    ),
                                    Some(
                                        "use grant_perm, deny_perm, or leave the node undefined; op does not grant permissions",
                                    ),
                                );
                            }
                        }
                        "tp" => {
                            let player = field(action, 1);
                            let Some(player_id) = players.get(player).copied() else {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!("tp for player '{player}': player is not online"),
                                    Some("join the player before teleporting"),
                                );
                                continue;
                            };
                            let (x, y, z) = match (
                                parse_decimal(kind, "x", field(action, 2)),
                                parse_decimal(kind, "y", field(action, 3)),
                                parse_decimal(kind, "z", field(action, 4)),
                            ) {
                                (Ok(x), Ok(y), Ok(z)) => (x, y, z),
                                (Err(err), _, _) | (_, Err(err), _) | (_, _, Err(err)) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_argument",
                                        err,
                                        Some("use finite decimal coordinates"),
                                    );
                                    continue;
                                }
                            };
                            let world_name = field(action, 5);
                            let world = match ensure_world(&mut host, world_name) {
                                Ok(world) => world,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_world",
                                        err,
                                        Some("use a valid world name such as 'overworld'"),
                                    );
                                    continue;
                                }
                            };
                            let mut teleported = false;
                            let mut tp_error: Option<String> = None;
                            let found =
                                host.server_mut()
                                    .with_player(player_id, &mut |player_view| {
                                        teleported = true;
                                        if let Err(err) = player_view.teleport(Location::at(
                                            world.clone(),
                                            x,
                                            y,
                                            z,
                                        )) {
                                            tp_error = Some(err.to_string());
                                        }
                                    });
                            if !found || !teleported {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!("tp for player '{player}': player is not online"),
                                    Some("join the player before teleporting"),
                                );
                            } else if let Some(err) = tp_error {
                                errors.push(
                                    action_index,
                                    kind,
                                    "action_failed",
                                    format!("tp for player '{player}' failed: {err}"),
                                    Some("check the destination location is valid"),
                                );
                            }
                        }
                        "place" => {
                            let player = field(action, 1);
                            let Some(player_id) = players.get(player).copied() else {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!(
                                        "place for player '{player}': player is not online"
                                    ),
                                    Some("join the player before placing blocks"),
                                );
                                continue;
                            };
                            let pos = match (
                                parse_coord(kind, "x", field(action, 2)),
                                parse_coord(kind, "y", field(action, 3)),
                                parse_coord(kind, "z", field(action, 4)),
                            ) {
                                (Ok(x), Ok(y), Ok(z)) => BlockPos::new(x, y, z),
                                (Err(err), _, _) | (_, Err(err), _) | (_, _, Err(err)) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_argument",
                                        err,
                                        Some("use integer block coordinates"),
                                    );
                                    continue;
                                }
                            };
                            let material = field(action, 5);
                            let world_name = field(action, 6);
                            let world = match ensure_world(&mut host, world_name) {
                                Ok(world) => world,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_world",
                                        err,
                                        Some("use a valid world name such as 'overworld'"),
                                    );
                                    continue;
                                }
                            };
                            let material_id = match MaterialId::parse(material) {
                                Ok(material) => material,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_material",
                                        format!(
                                            "invalid material '{material}' for place: {err}"
                                        ),
                                        Some("use a material name such as 'stone' or 'minecraft:stone'"),
                                    );
                                    continue;
                                }
                            };
                            let replaced_state = match world_block(&mut host, &world, pos) {
                                Ok(state) => state,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "action_failed",
                                        format!("place failed: {err}"),
                                        Some("check the world is loaded"),
                                    );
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
                                        errors.push(
                                            action_index,
                                            kind,
                                            "action_failed",
                                            format!("place set_block failed: {err}"),
                                            Some("check the world is loaded"),
                                        );
                                    }
                                }
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "event_failed",
                                        format!(
                                            "place at ({}, {}, {}) event failed: {err}",
                                            pos.x, pos.y, pos.z
                                        ),
                                        Some("check BlockPlaceEvent listeners for panics or errors"),
                                    );
                                }
                            }
                        }
                        "break" => {
                            let player = field(action, 1);
                            let Some(player_id) = players.get(player).copied() else {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!(
                                        "break for player '{player}': player is not online"
                                    ),
                                    Some("join the player before breaking blocks"),
                                );
                                continue;
                            };
                            let pos = match (
                                parse_coord(kind, "x", field(action, 2)),
                                parse_coord(kind, "y", field(action, 3)),
                                parse_coord(kind, "z", field(action, 4)),
                            ) {
                                (Ok(x), Ok(y), Ok(z)) => BlockPos::new(x, y, z),
                                (Err(err), _, _) | (_, Err(err), _) | (_, _, Err(err)) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_argument",
                                        err,
                                        Some("use integer block coordinates"),
                                    );
                                    continue;
                                }
                            };
                            let world_name = field(action, 5);
                            let world = match ensure_world(&mut host, world_name) {
                                Ok(world) => world,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_world",
                                        err,
                                        Some("use a valid world name such as 'overworld'"),
                                    );
                                    continue;
                                }
                            };
                            let block = match world_block(&mut host, &world, pos) {
                                Ok(state) => state,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "action_failed",
                                        format!("break failed: {err}"),
                                        Some("check the world is loaded"),
                                    );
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
                                        errors.push(
                                            action_index,
                                            kind,
                                            "action_failed",
                                            format!("break set_block failed: {err}"),
                                            Some("check the world is loaded"),
                                        );
                                    }
                                }
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "event_failed",
                                        format!(
                                            "break at ({}, {}, {}) event failed: {err}",
                                            pos.x, pos.y, pos.z
                                        ),
                                        Some("check BlockBreakEvent listeners for panics or errors"),
                                    );
                                }
                            }
                        }
                        "assert_block" => {
                            let pos = match (
                                parse_coord(kind, "x", field(action, 1)),
                                parse_coord(kind, "y", field(action, 2)),
                                parse_coord(kind, "z", field(action, 3)),
                            ) {
                                (Ok(x), Ok(y), Ok(z)) => BlockPos::new(x, y, z),
                                (Err(err), _, _) | (_, Err(err), _) | (_, _, Err(err)) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_argument",
                                        err,
                                        Some("use integer block coordinates"),
                                    );
                                    continue;
                                }
                            };
                            let material = field(action, 4);
                            let world_name = field(action, 5);
                            let world = match ensure_world(&mut host, world_name) {
                                Ok(world) => world,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_world",
                                        err,
                                        Some("use a valid world name such as 'overworld'"),
                                    );
                                    continue;
                                }
                            };
                            let material_id = match MaterialId::parse(material) {
                                Ok(material) => material,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_material",
                                        format!(
                                            "invalid material '{material}' for assert_block: {err}"
                                        ),
                                        Some("use a material name such as 'stone' or 'minecraft:stone'"),
                                    );
                                    continue;
                                }
                            };
                            let actual = match world_block(&mut host, &world, pos) {
                                Ok(state) => state,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "action_failed",
                                        format!("assert_block failed: {err}"),
                                        Some("check the world is loaded"),
                                    );
                                    continue;
                                }
                            };
                            if actual.material != material_id {
                                errors.push(
                                    action_index,
                                    kind,
                                    "assertion_failed",
                                    format!(
                                        "assert_block failed at ({}, {}, {}) in '{world_name}': expected '{material}', found '{}'",
                                        pos.x, pos.y, pos.z, actual.material
                                    ),
                                    Some("check the preceding place/break actions and plugin listeners"),
                                );
                            }
                        }
                        "spawn_entity" => {
                            let (x, y, z) = match (
                                parse_decimal(kind, "x", field(action, 1)),
                                parse_decimal(kind, "y", field(action, 2)),
                                parse_decimal(kind, "z", field(action, 3)),
                            ) {
                                (Ok(x), Ok(y), Ok(z)) => (x, y, z),
                                (Err(err), _, _) | (_, Err(err), _) | (_, _, Err(err)) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_argument",
                                        err,
                                        Some("use finite decimal coordinates"),
                                    );
                                    continue;
                                }
                            };
                            let entity_type = field(action, 4);
                            let entity_key = match NamespacedKey::parse(entity_type) {
                                Ok(key) => key,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_argument",
                                        format!(
                                            "invalid entity type '{entity_type}' for spawn_entity: {err}"
                                        ),
                                        Some("use an entity type such as 'zombie' or 'minecraft:zombie'"),
                                    );
                                    continue;
                                }
                            };
                            let world_name = field(action, 5);
                            let world = match ensure_world(&mut host, world_name) {
                                Ok(world) => world,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_world",
                                        err,
                                        Some("use a valid world name such as 'overworld'"),
                                    );
                                    continue;
                                }
                            };
                            let location = Location::at(world.clone(), x, y, z);
                            let mut spawned: Option<EntityId> = None;
                            let mut spawn_error: Option<String> = None;
                            let found = host.server_mut().with_world(
                                &world,
                                &mut |world_view| {
                                    match world_view
                                        .spawn_entity(entity_key.clone(), location.clone())
                                    {
                                        Ok(id) => spawned = Some(id),
                                        Err(err) => spawn_error = Some(err.to_string()),
                                    }
                                },
                            );
                            if !found {
                                errors.push(
                                    action_index,
                                    kind,
                                    "action_failed",
                                    format!("spawn_entity failed: world '{world_name}' is not loaded"),
                                    Some("check the world was created successfully"),
                                );
                                continue;
                            }
                            if let Some(err) = spawn_error {
                                errors.push(
                                    action_index,
                                    kind,
                                    "action_failed",
                                    format!("spawn_entity failed in world '{world_name}': {err}"),
                                    Some("check the entity type and world"),
                                );
                                continue;
                            }
                            if let Some(entity_id) = spawned {
                                let mut event = EntitySpawnEvent {
                                    entity_id,
                                    entity_type: entity_key,
                                    location,
                                    loaded_from_disk: false,
                                    cancelled: false,
                                };
                                match dispatch_event(&mut host, &mut event) {
                                    Ok(()) => {
                                        if event.cancelled {
                                            host.server_mut().with_world(
                                                &world,
                                                &mut |world_view| {
                                                    let _ = world_view.remove_entity(entity_id);
                                                },
                                            );
                                        }
                                    }
                                    Err(err) => {
                                        errors.push(
                                            action_index,
                                            kind,
                                            "event_failed",
                                            format!(
                                                "spawn_entity at ({x}, {y}, {z}) event failed: {err}"
                                            ),
                                            Some("check EntitySpawnEvent listeners for panics or errors"),
                                        );
                                    }
                                }
                            }
                        }
                        "open_container" => {
                            let player = field(action, 1);
                            let Some(player_id) = players.get(player).copied() else {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!(
                                        "open_container for player '{player}': player is not online"
                                    ),
                                    Some("join the player before opening a container"),
                                );
                                continue;
                            };
                            let pos = match (
                                parse_coord(kind, "x", field(action, 2)),
                                parse_coord(kind, "y", field(action, 3)),
                                parse_coord(kind, "z", field(action, 4)),
                            ) {
                                (Ok(x), Ok(y), Ok(z)) => BlockPos::new(x, y, z),
                                (Err(err), _, _) | (_, Err(err), _) | (_, _, Err(err)) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_argument",
                                        err,
                                        Some("use integer block coordinates"),
                                    );
                                    continue;
                                }
                            };
                            let container_kind = match parse_inventory_kind(field(action, 5)) {
                                Ok(container_kind) => container_kind,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_argument",
                                        err,
                                        Some("use a container kind such as 'chest', 'barrel', or 'hopper'"),
                                    );
                                    continue;
                                }
                            };
                            let world_name = field(action, 6);
                            let world = match ensure_world(&mut host, world_name) {
                                Ok(world) => world,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_world",
                                        err,
                                        Some("use a valid world name such as 'overworld'"),
                                    );
                                    continue;
                                }
                            };
                            let holder = InventoryHolder::Block {
                                world: world.clone(),
                                pos,
                            };
                            let mut stored_inventory: Option<Inventory> = None;
                            let _ = host.server_mut().with_container_world(
                                &world,
                                &mut |container_world| {
                                    container_world.with_container(pos, &mut |inventory| {
                                        stored_inventory = Some(inventory.clone());
                                    });
                                },
                            );
                            let base_inventory = match stored_inventory {
                                Some(inventory) => inventory,
                                None => Inventory::new(container_kind)
                                    .with_holder(holder.clone()),
                            };
                            let mut inventory_to_open = Some(base_inventory);
                            let mut opened_id: Option<InventoryId> = None;
                            let mut open_error: Option<String> = None;
                            let found = host.server_mut().with_player(
                                player_id,
                                &mut |player_view| {
                                    let Some(inventory) = inventory_to_open.take() else {
                                        return;
                                    };
                                    match player_view.open_inventory(
                                        inventory,
                                        Component::text(format!("{container_kind:?}")),
                                    ) {
                                        Ok(id) => opened_id = Some(id),
                                        Err(err) => open_error = Some(err.to_string()),
                                    }
                                },
                            );
                            if !found {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!(
                                        "open_container for player '{player}': player is not online"
                                    ),
                                    Some("join the player before opening a container"),
                                );
                                continue;
                            }
                            if let Some(err) = open_error {
                                errors.push(
                                    action_index,
                                    kind,
                                    "action_failed",
                                    format!(
                                        "open_container for player '{player}' failed: {err}"
                                    ),
                                    Some("check the player is online and the container kind is valid"),
                                );
                                continue;
                            }
                            if let Some(inventory_id) = opened_id {
                                let mut event = InventoryOpenEvent {
                                    player: player_id,
                                    inventory_id,
                                    inventory_kind: container_kind,
                                    holder: Some(holder),
                                    cancelled: false,
                                };
                                match dispatch_event(&mut host, &mut event) {
                                    Ok(()) => {
                                        if event.cancelled {
                                            host.server_mut().with_player(
                                                player_id,
                                                &mut |player_view| player_view.close_inventory(),
                                            );
                                        }
                                    }
                                    Err(err) => {
                                        errors.push(
                                            action_index,
                                            kind,
                                            "event_failed",
                                            format!("open_container event failed: {err}"),
                                            Some("check InventoryOpenEvent listeners for panics or errors"),
                                        );
                                    }
                                }
                            }
                        }
                        "give_item" => {
                            let player = field(action, 1);
                            let Some(player_id) = players.get(player).copied() else {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!("give_item for player '{player}': player is not online"),
                                    Some("join the player before giving items"),
                                );
                                continue;
                            };
                            let material = field(action, 2);
                            let material_id = match MaterialId::parse(material) {
                                Ok(material) => material,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_material",
                                        format!(
                                            "invalid material '{material}' for give_item: {err}"
                                        ),
                                        Some("use a material name such as 'stone' or 'minecraft:stone'"),
                                    );
                                    continue;
                                }
                            };
                            let count: u32 = match field(action, 3).parse() {
                                Ok(count) => count,
                                Err(_) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_argument",
                                        format!(
                                            "invalid item count '{}' for give_item",
                                            field(action, 3)
                                        ),
                                        Some("use a non-negative integer item count"),
                                    );
                                    continue;
                                }
                            };
                            let mut remaining = count;
                            let mut leftover: Option<ItemStack> = None;
                            let mut item_error: Option<String> = None;
                            let found = host.server_mut().with_player(
                                player_id,
                                &mut |player_view| {
                                    while remaining > 0 {
                                        let chunk = remaining.min(64) as u8;
                                        match ItemStack::new(material_id.clone(), chunk) {
                                            Ok(item) => match player_view
                                                .inventory_mut()
                                                .add_item(item, 64)
                                            {
                                                Some(leftover_item) => {
                                                    leftover = Some(leftover_item);
                                                    break;
                                                }
                                                None => remaining -= u32::from(chunk),
                                            },
                                            Err(err) => {
                                                item_error = Some(err.to_string());
                                                break;
                                            }
                                        }
                                    }
                                },
                            );
                            if !found {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!("give_item for player '{player}': player is not online"),
                                    Some("join the player before giving items"),
                                );
                                continue;
                            }
                            if let Some(err) = item_error {
                                errors.push(
                                    action_index,
                                    kind,
                                    "action_failed",
                                    format!("give_item for player '{player}' failed: {err}"),
                                    Some("check the material and item count"),
                                );
                                continue;
                            }
                            if let Some(leftover_item) = leftover {
                                errors.push(
                                    action_index,
                                    kind,
                                    "inventory_full",
                                    format!(
                                        "give_item for player '{player}' could not store all '{}': {} remained",
                                        material, leftover_item.amount
                                    ),
                                    Some("use a smaller count or clear player inventory slots"),
                                );
                            }
                        }
                        "assert_inventory" => {
                            let player = field(action, 1);
                            let Some(player_id) = players.get(player).copied() else {
                                errors.push(
                                    action_index,
                                    kind,
                                    "player_not_online",
                                    format!(
                                        "assert_inventory for player '{player}': player is not online"
                                    ),
                                    Some("join the player before checking inventory"),
                                );
                                continue;
                            };
                            let material = field(action, 2);
                            let material_id = match MaterialId::parse(material) {
                                Ok(material) => material,
                                Err(err) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_material",
                                        format!(
                                            "invalid material '{material}' for assert_inventory: {err}"
                                        ),
                                        Some("use a material name such as 'stone' or 'minecraft:stone'"),
                                    );
                                    continue;
                                }
                            };
                            let expected: u32 = match field(action, 3).parse() {
                                Ok(count) => count,
                                Err(_) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_argument",
                                        format!(
                                            "invalid item count '{}' for assert_inventory",
                                            field(action, 3)
                                        ),
                                        Some("use a non-negative integer item count"),
                                    );
                                    continue;
                                }
                            };
                            let mut actual: u32 = 0;
                            let found = host.server_mut().with_player(
                                player_id,
                                &mut |player_view| {
                                    for stack in player_view.inventory().get_contents().into_iter().flatten() {
                                        if stack.material == material_id {
                                            actual = actual.saturating_add(u32::from(stack.amount));
                                        }
                                    }
                                },
                            );
                            if !found {
                                errors.push(
                                    action_index,
                                    kind,
                                    "action_failed",
                                    format!(
                                        "assert_inventory failed for player '{player}': player is not online"
                                    ),
                                    Some("join the player before checking inventory"),
                                );
                                continue;
                            }
                            if actual != expected {
                                errors.push(
                                    action_index,
                                    kind,
                                    "assertion_failed",
                                    format!(
                                        "assert_inventory failed for player '{player}': expected {expected} '{material}', found {actual}"
                                    ),
                                    Some("check preceding give_item actions and plugin inventory listeners"),
                                );
                            }
                        }
                        "assert_entity_count" => {
                            let entity_type = field(action, 1);
                            let expected: u32 = match field(action, 2).parse() {
                                Ok(count) => count,
                                Err(_) => {
                                    errors.push(
                                        action_index,
                                        kind,
                                        "invalid_argument",
                                        format!(
                                            "invalid entity count '{}' for assert_entity_count",
                                            field(action, 2)
                                        ),
                                        Some("use a non-negative integer entity count"),
                                    );
                                    continue;
                                }
                            };
                            let entity_filter = if entity_type == "*" {
                                None
                            } else {
                                match NamespacedKey::parse(entity_type) {
                                    Ok(key) => Some(key),
                                    Err(err) => {
                                        errors.push(
                                            action_index,
                                            kind,
                                            "invalid_argument",
                                            format!(
                                                "invalid entity type '{entity_type}' for assert_entity_count: {err}"
                                            ),
                                            Some("use an entity type such as 'zombie', 'minecraft:zombie', or '*'"),
                                        );
                                        continue;
                                    }
                                }
                            };
                            let world_filter = field(action, 3);
                            let worlds: Vec<WorldId> = if world_filter == "*" {
                                host.server().world_ids()
                            } else {
                                match ensure_world(&mut host, world_filter) {
                                    Ok(world) => vec![world],
                                    Err(err) => {
                                        errors.push(
                                            action_index,
                                            kind,
                                            "invalid_world",
                                            err,
                                            Some("use a valid world name such as 'overworld', or '*' for all worlds"),
                                        );
                                        continue;
                                    }
                                }
                            };
                            let mut actual: u32 = 0;
                            for world_id in worlds {
                                if let Some(world) = host.server().mock_world(&world_id) {
                                    for entity in world.entities() {
                                        let matches = match &entity_filter {
                                            None => true,
                                            Some(expected_key) => &entity.kind == expected_key,
                                        };
                                        if matches {
                                            actual = actual.saturating_add(1);
                                        }
                                    }
                                }
                            }
                            if actual != expected {
                                errors.push(
                                    action_index,
                                    kind,
                                    "assertion_failed",
                                    format!(
                                        "assert_entity_count failed for entity_type '{entity_type}' in world '{world_filter}': expected {expected}, found {actual}"
                                    ),
                                    Some("check preceding spawn_entity actions and plugin spawn listeners"),
                                );
                            }
                        }
                        "assert_msg" => {
                            let needle_raw = field(action, 1);
                            capture_player_messages(&host, &players, &mut captured_messages);
                            let needle = needle_raw.to_lowercase();
                            let matched = captured_messages
                                .iter()
                                .any(|message| message.to_lowercase().contains(&needle));
                            if !matched {
                                errors.push(
                                    action_index,
                                    kind,
                                    "assertion_failed",
                                    format!(
                                        "assert_msg failed: no captured message contains '{needle_raw}'"
                                    ),
                                    Some("check the plugin sent the expected message to an online player or broadcast"),
                                );
                            }
                        }
                        "assert_no_msg" => {
                            let needle_raw = field(action, 1);
                            capture_player_messages(&host, &players, &mut captured_messages);
                            let needle = needle_raw.to_lowercase();
                            if let Some(message) = captured_messages
                                .iter()
                                .find(|message| message.to_lowercase().contains(&needle))
                            {
                                errors.push(
                                    action_index,
                                    kind,
                                    "assertion_failed",
                                    format!(
                                        "assert_no_msg failed: captured message '{message}' contains '{needle_raw}'"
                                    ),
                                    Some("check the plugin did not send the forbidden message"),
                                );
                            }
                        }
                        other => {
                            errors.push(
                                action_index,
                                kind,
                                "unknown_action",
                                format!("unknown action kind '{other}'"),
                                Some("update the sim harness renderer for this action kind"),
                            );
                        }
                    }
                }
            }
            Err(err) => errors.push(
                0,
                "setup",
                "world_setup_failed",
                format!("failed to create overworld: {err}"),
                Some("check the default world id"),
            ),
        }
    }

    if enabled {
        match manager.disable_plugin(&plugin_name, &mut host) {
            Ok(()) => disabled = true,
            Err(err) => errors.push(
                0,
                "cleanup",
                "disable_failed",
                format!("disable failed: {err}"),
                Some("inspect on_disable for returned errors or panics"),
            ),
        }
    }

    print_summary(
        enabled,
        disabled,
        actions_executed,
        ticks_advanced,
        &command_results,
        &errors.messages,
        &errors.frames,
        BRIDGE_STRICT,
    );
}
"##;

const CONFORMANCE_TEMPLATE: &str = r##"#![forbid(unsafe_code)]

use sunrise_plugin_sdk::command::CommandSpec;
use sunrise_plugin_sdk::prelude::*;
use __CRATE__::__STRUCT__;

const EXPECTED_SERVICES: usize = __EXPECTED_SERVICES__;
const BRIDGE_STRICT: bool = __BRIDGE_STRICT__;

struct ConformanceCheck {
    id: &'static str,
    category: &'static str,
    passed: bool,
    detail: String,
}

fn check(
    checks: &mut Vec<ConformanceCheck>,
    id: &'static str,
    category: &'static str,
    passed: bool,
    detail: impl Into<String>,
) {
    checks.push(ConformanceCheck {
        id,
        category,
        passed,
        detail: detail.into(),
    });
}

fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{{{:x}}}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out
}

fn validate_usage_token(token: &str) -> Option<String> {
    let inner = if token.starts_with('<') && token.ends_with('>') {
        &token[1..token.len() - 1]
    } else if token.starts_with('[') && token.ends_with(']') {
        &token[1..token.len() - 1]
    } else {
        return Some(format!(
            "usage token '{token}' must use <name:kind> or [name:kind]"
        ));
    };
    match inner.split_once(':') {
        Some((name, kind))
            if !name.trim().is_empty()
                && !kind.trim().is_empty()
                && kind
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-') =>
        {
            None
        }
        _ => Some(format!(
            "usage token '{token}' must use <name:kind> with non-empty name and kind"
        )),
    }
}

fn validate_command_spec(spec: &CommandSpec) -> Vec<String> {
    let mut issues = Vec::new();
    if spec.name.trim().is_empty() || spec.name.contains(char::is_whitespace) {
        issues.push(format!("command name '{}' is invalid", spec.name));
    }
    for token in spec.usage.split_whitespace().skip(1) {
        let is_arg_token = token.starts_with('<')
            || token.starts_with('[')
            || token.ends_with('>')
            || token.ends_with(']');
        if is_arg_token {
            if let Some(issue) = validate_usage_token(token) {
                issues.push(format!("command '{}': {issue}", spec.name));
            }
        } else if token
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '<' | '>' | '[' | ']'))
        {
            issues.push(format!(
                "command '{}': usage literal '{token}' is invalid",
                spec.name
            ));
        }
    }
    for arg in &spec.args {
        if arg.name.trim().is_empty() {
            issues.push(format!("command '{}' has an arg with an empty name", spec.name));
        }
    }
    for subcommand in &spec.subcommands {
        issues.extend(validate_command_spec(subcommand));
    }
    issues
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
        ServerContext::chunk_world_host(host).is_none(),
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

struct ObservePanicPlugin {
    meta: PluginMeta,
}

impl Plugin for ObservePanicPlugin {
    fn meta(&self) -> &PluginMeta {
        &self.meta
    }

    fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        ctx.subscribe::<PlayerJoinEvent>(EventPriority::Normal, |_event, _server| {
            panic!("conformance observe fault injection");
        });
        Ok(())
    }
}

struct EnablePanicPlugin {
    meta: PluginMeta,
}

impl Plugin for EnablePanicPlugin {
    fn meta(&self) -> &PluginMeta {
        &self.meta
    }

    fn on_enable(&mut self, _ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        panic!("conformance enable fault injection");
    }
}

fn main() {
    let mut checks = Vec::new();
    let mut plugin_name = String::new();
    let mut plugin_version = String::new();
    let mut api_version = "missing".to_owned();

    let data_dir = std::env::current_dir()
        .map(|dir| dir.join("conformance-data"))
        .unwrap_or_else(|_| std::path::PathBuf::from("conformance-data"));
    if let Err(err) = std::fs::create_dir_all(&data_dir) {
        check(
            &mut checks,
            "lifecycle.data_dir",
            "lifecycle",
            false,
            format!("failed to create conformance data directory: {err}"),
        );
    }
    let mut host = LiveServerHost::new();
    host.server_mut().set_data_dir(data_dir);
    let mut manager = PluginManager::new();
    let plugin = __STRUCT__::default();
    plugin_name = plugin.meta().name.clone();
    plugin_version = plugin.meta().version.clone();
    api_version = plugin
        .meta()
        .api_version
        .map(|v| format!("{}.{}", v.major, v.minor))
        .unwrap_or_else(|| "missing".to_owned());

    let baseline_services = host.services().len();
    let baseline_commands = host.commands().command_count();
    let baseline_listeners = host.event_bus().listener_count();

    let mut registered = false;
    match manager.register(Box::new(plugin)) {
        Ok(()) => {
            registered = true;
            check(
                &mut checks,
                "lifecycle.register",
                "lifecycle",
                true,
                format!("registered plugin '{}' v{} (api {})", plugin_name, plugin_version, api_version),
            );
        }
        Err(err) => {
            check(
                &mut checks,
                "lifecycle.register",
                "lifecycle",
                false,
                format!("register failed: {err}"),
            );
        }
    }

    let mut enabled = false;
    if registered {
        match manager.enable_plugin(&plugin_name, &mut host) {
            Ok(()) => {
                enabled = manager.state(&plugin_name) == Some(&PluginState::Enabled);
                check(
                    &mut checks,
                    "lifecycle.enable",
                    "lifecycle",
                    enabled,
                    if enabled {
                        format!("plugin '{}' enabled", plugin_name)
                    } else {
                        format!("plugin '{}' state is not Enabled", plugin_name)
                    },
                );
            }
            Err(err) => check(
                &mut checks,
                "lifecycle.enable",
                "lifecycle",
                false,
                format!("enable failed: {err}"),
            ),
        }
    }

    if enabled {
        let specs = host.commands().registered_specs();
        let mut command_issues = Vec::new();
        let mut seen_names = Vec::new();
        for spec in &specs {
            command_issues.extend(validate_command_spec(spec));
            if !seen_names.contains(&spec.name) {
                seen_names.push(spec.name.clone());
            }
        }
        command_issues.sort();
        command_issues.dedup();
        check(
            &mut checks,
            "commands.name_kind_registration",
            "commands",
            command_issues.is_empty(),
            if command_issues.is_empty() {
                format!(
                    "registered {} command(s) with valid <name:kind> usage tokens: {}",
                    specs.len(),
                    seen_names.join(", ")
                )
            } else {
                command_issues.join("; ")
            },
        );

        let services_after_enable = host.services().len();
        let services_ok = if EXPECTED_SERVICES > 0 {
            services_after_enable >= baseline_services + EXPECTED_SERVICES
        } else {
            services_after_enable >= baseline_services
        };
        check(
            &mut checks,
            "services.contract_registration",
            "services",
            services_ok,
            format!(
                "service registry holds {} service(s) after enable (expected at least {} declared contract(s))",
                services_after_enable,
                EXPECTED_SERVICES
            ),
        );

        match manager.reload_plugin(&plugin_name, &mut host) {
            Ok(()) => {
                let reloaded = manager.state(&plugin_name) == Some(&PluginState::Enabled);
                let specs_after = host.commands().registered_specs();
                let stable_commands = specs_after.len() == specs.len();
                check(
                    &mut checks,
                    "lifecycle.reload",
                    "lifecycle",
                    reloaded && stable_commands,
                    format!(
                        "reload state={:?} commands_before={} commands_after={}",
                        manager.state(&plugin_name),
                        specs.len(),
                        specs_after.len()
                    ),
                );
            }
            Err(err) => check(
                &mut checks,
                "lifecycle.reload",
                "lifecycle",
                false,
                format!("reload failed: {err}"),
            ),
        }
    }

    if enabled && BRIDGE_STRICT {
        let gaps = bridge_strict_capability_gaps(&mut host);
        check(
            &mut checks,
            "bridge_strict.capabilities",
            "bridge_strict",
            gaps.is_empty(),
            if gaps.is_empty() {
                "bridge-strict capability parity checks passed".to_owned()
            } else {
                gaps.join("; ")
            },
        );
    }

    let mut probe_host = LiveServerHost::new();
    let mut probe_manager = PluginManager::new();
    let probe_meta = PluginMeta::new("sunrise-conformance-probe", "0.1.0")
        .with_api_version(CURRENT_API_VERSION);
    let probe_ready = probe_manager
        .register(Box::new(ObservePanicPlugin { meta: probe_meta }))
        .is_ok()
        && probe_manager
            .enable_plugin("sunrise-conformance-probe", &mut probe_host)
            .is_ok();
    let mut observe_event = PlayerJoinEvent {
        player: PlayerId::new(1),
        join_message: None,
    };
    let contained = if probe_ready {
        dispatch_event_observe(&mut probe_host, &mut observe_event).is_ok()
    } else {
        false
    };
    check(
        &mut checks,
        "fault_containment.observe_panic",
        "fault_containment",
        contained,
        if contained {
            "panicking observe handler was contained and dispatch returned Ok".to_owned()
        } else {
            "panicking observe handler escaped containment".to_owned()
        },
    );

    let mut lifecycle_host = LiveServerHost::new();
    let mut lifecycle_manager = PluginManager::new();
    let panic_meta = PluginMeta::new("sunrise-conformance-panic", "0.1.0")
        .with_api_version(CURRENT_API_VERSION);
    let panic_enable = lifecycle_manager
        .register(Box::new(EnablePanicPlugin { meta: panic_meta }))
        .is_ok()
        && lifecycle_manager
            .enable_plugin("sunrise-conformance-panic", &mut lifecycle_host)
            .is_err()
        && matches!(
            lifecycle_manager.state("sunrise-conformance-panic"),
            Some(PluginState::Failed(_))
        );
    check(
        &mut checks,
        "fault_containment.enable_panic",
        "fault_containment",
        panic_enable,
        if panic_enable {
            "panicking on_enable was isolated and marked Failed".to_owned()
        } else {
            "panicking on_enable was not isolated correctly".to_owned()
        },
    );

    if enabled {
        match manager.disable_plugin(&plugin_name, &mut host) {
            Ok(()) => {
                let commands_after = host.commands().command_count();
                let services_after = host.services().len();
                let listeners_after = host.event_bus().listener_count();
                let disabled = manager.state(&plugin_name) == Some(&PluginState::Disabled);
                check(
                    &mut checks,
                    "lifecycle.disable",
                    "lifecycle",
                    disabled,
                    format!("state after disable: {:?}", manager.state(&plugin_name)),
                );
                check(
                    &mut checks,
                    "cleanup.commands",
                    "cleanup",
                    commands_after == baseline_commands,
                    format!(
                        "commands after disable: {} (baseline {})",
                        commands_after, baseline_commands
                    ),
                );
                check(
                    &mut checks,
                    "cleanup.services",
                    "cleanup",
                    services_after == baseline_services,
                    format!(
                        "services after disable: {} (baseline {})",
                        services_after, baseline_services
                    ),
                );
                check(
                    &mut checks,
                    "cleanup.listeners",
                    "cleanup",
                    listeners_after == baseline_listeners,
                    format!(
                        "listeners after disable: {} (baseline {})",
                        listeners_after, baseline_listeners
                    ),
                );
            }
            Err(err) => check(
                &mut checks,
                "lifecycle.disable",
                "lifecycle",
                false,
                format!("disable failed: {err}"),
            ),
        }
    }

    let host_mode = if BRIDGE_STRICT { "bridge-strict" } else { "live" };
    let rendered: Vec<String> = checks
        .iter()
        .map(|item| {
            format!(
                "{{\"id\":\"{}\",\"category\":\"{}\",\"passed\":{},\"detail\":\"{}\"}}",
                json_escape(item.id),
                json_escape(item.category),
                item.passed,
                json_escape(&item.detail)
            )
        })
        .collect();
    println!(
        "__OUTPUT_MARKER__{{\"plugin_name\":\"{}\",\"plugin_version\":\"{}\",\"api_version\":\"{}\",\"host\":\"{}\",\"checks\":[{}]}}",
        json_escape(&plugin_name),
        json_escape(&plugin_version),
        json_escape(&api_version),
        host_mode,
        rendered.join(",")
    );
}
"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn render(actions: &[Action], bridge_strict: bool) -> String {
        render_harness_main(&HarnessSpec {
            crate_ident: "demo_plugin",
            struct_name: "DemoPlugin",
            case_name: "basic-case",
            actions,
            bridge_strict,
        })
    }

    #[test]
    fn renders_cargo_manifest_with_dependencies() {
        let manifest = render_harness_cargo_toml(
            "my-plugin",
            "my_plugin",
            std::path::Path::new("/tmp/plugin \"dir\""),
            "{ path = \"/tmp/sdk\" }",
        );
        assert!(manifest.contains("name = \"sunrise-plugin-sim-harness\""));
        assert!(manifest.contains("name = \"sim-harness\""));
        assert!(manifest.contains("[workspace]"));
        assert!(manifest.contains(
            "my_plugin = { package = \"my-plugin\", path = \"/tmp/plugin \\\"dir\\\"\" }"
        ));
        assert!(manifest.contains("sunrise-plugin-sdk = { path = \"/tmp/sdk\" }"));
    }

    #[test]
    fn rendered_permissions_are_fail_closed_and_support_grant_deny_assert() {
        let source = render(
            &[
                Action::Join("Alice".to_owned()),
                Action::GrantPerm {
                    player: "Alice".to_owned(),
                    permission: "demo.use".to_owned(),
                },
                Action::DenyPerm {
                    player: "Alice".to_owned(),
                    permission: "demo.admin".to_owned(),
                },
                Action::AssertPerm {
                    player: "Alice".to_owned(),
                    permission: "demo.unknown".to_owned(),
                    expected: PermExpectation::Undefined,
                },
            ],
            false,
        );
        assert!(source.contains(".unwrap_or(Tristate::Undefined)"));
        assert!(source.contains("_ => \"unknown\""));
        assert!(!source.contains("None => Tristate::True"));
        assert!(source.contains("const CASE_NAME: &str = \"basic-case\";"));
        assert!(source.contains("&[\"grant_perm\", \"Alice\", \"demo.use\"]"));
        assert!(source.contains("&[\"deny_perm\", \"Alice\", \"demo.admin\"]"));
        assert!(source.contains("&[\"assert_perm\", \"Alice\", \"demo.unknown\", \"undefined\"]"));
        assert!(source.contains("Op level only; permission nodes stay fail-closed."));
        assert!(source.contains("permissions.grant(player_id, permission);"));
        assert!(source.contains("permissions.deny(player_id, permission);"));
        assert!(source.contains("permissions.check_permission(player_id, permission)"));
    }

    #[test]
    fn rendered_actions_include_sim_v3_verbs_and_structured_frames() {
        let source = render(
            &[
                Action::SpawnEntity {
                    x: 1.5,
                    y: 64.0,
                    z: -2.5,
                    entity_type: "zombie".to_owned(),
                    world: "overworld".to_owned(),
                },
                Action::OpenContainer {
                    player: "Alice".to_owned(),
                    x: 1,
                    y: 65,
                    z: 2,
                    kind: "chest".to_owned(),
                    world: "overworld".to_owned(),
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
            ],
            false,
        );
        assert!(
            source.contains(
                "&[\"spawn_entity\", \"1.5\", \"64\", \"-2.5\", \"zombie\", \"overworld\"]"
            )
        );
        assert!(source.contains(
            "&[\"open_container\", \"Alice\", \"1\", \"65\", \"2\", \"chest\", \"overworld\"]"
        ));
        assert!(source.contains("&[\"give_item\", \"Alice\", \"diamond\", \"3\"]"));
        assert!(source.contains("&[\"assert_inventory\", \"Alice\", \"diamond\", \"3\"]"));
        assert!(source.contains("&[\"assert_entity_count\", \"zombie\", \"1\", \"*\"]"));
        assert!(source.contains("fn parse_inventory_kind"));
        assert!(source.contains("fn create_mock_world"));
        assert!(source.contains("with_container_world"));
        assert!(source.contains("world.set_container"));
        assert!(source.contains("\\\"case\\\":"));
        assert!(source.contains("\\\"action_index\\\":"));
        assert!(source.contains("\\\"error_frames\\\":"));
        assert!(source.contains("error_frame"));
    }

    #[test]
    fn conformance_template_wires_bridge_strict_and_literal_usage_tokens() {
        let strict = render_conformance_main("demo_plugin", "DemoPlugin", 0, true);
        assert!(strict.contains("const BRIDGE_STRICT: bool = true;"));
        assert!(strict.contains("bridge_strict_capability_gaps"));
        assert!(strict.contains("\"bridge_strict.capabilities\""));
        assert!(strict.contains("ServerContext::chunk_world_host(host).is_none()"));
        assert!(strict.contains("let is_arg_token"));
        let live = render_conformance_main("demo_plugin", "DemoPlugin", 0, false);
        assert!(live.contains("const BRIDGE_STRICT: bool = false;"));
    }

    #[test]
    fn rendered_bridge_strict_mode_toggles_flag_and_gap_check() {
        let strict = render(&[Action::Reload], true);
        assert!(strict.contains("const BRIDGE_STRICT: bool = true;"));
        assert!(strict.contains("bridge_strict_capability_gaps"));
        assert!(strict.contains("\"bridge_strict_gap\""));

        let live = render(&[Action::Reload], false);
        assert!(live.contains("const BRIDGE_STRICT: bool = false;"));
        assert!(!live.contains("const BRIDGE_STRICT: bool = true;"));
        assert!(!live.contains("__CRATE__"));
        assert!(!live.contains("__ACTIONS__"));
        assert!(!live.contains("__CASE__"));
    }
}
