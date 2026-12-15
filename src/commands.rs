//! Command registration bridge hooks.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, Weak};

use mod_api::__private::{CommandExecutor, game::player_ref, split_command_registration};
use mod_api::DimensionKey;
use sunrise_plugin_sdk::actor::{CommandActor, MessageSink, VecMessageSink};
use sunrise_plugin_sdk::command::{ArgSpec, CommandContext, CommandHandler, CommandSpec};
use sunrise_plugin_sdk::identity::{PlayerId, PlayerRef};
use sunrise_plugin_sdk::live_host::LiveServerHost;
use sunrise_plugin_sdk::plugin::CommandResult;
use sunrise_plugin_sdk::server::{CommandHost, ServerContext};

use crate::{ActiveBridgeContext, BridgeState, PluginManagerGuard};

struct BridgeHost;

impl mod_api::Host for BridgeHost {}

impl mod_api::ServerHost for BridgeHost {}

mod_api::impl_host_areas!(BridgeHost);
mod_api::impl_server_host_areas!(BridgeHost);

fn dimension_for(world: &str) -> DimensionKey {
    match world {
        "minecraft:the_nether" | "the_nether" | "nether" => DimensionKey::NETHER,
        "minecraft:the_end" | "the_end" | "end" => DimensionKey::END,
        _ => DimensionKey::OVERWORLD,
    }
}

struct CommandHostGuard<'a> {
    host: LiveServerHost,
    state: &'a mut BridgeState,
}

impl<'a> CommandHostGuard<'a> {
    fn new(mut host: LiveServerHost, state: &'a mut BridgeState) -> Self {
        std::mem::swap(CommandHost::commands_mut(&mut host), &mut state.commands);
        Self { host, state }
    }
}

impl Drop for CommandHostGuard<'_> {
    fn drop(&mut self) {
        std::mem::swap(
            CommandHost::commands_mut(&mut self.host),
            &mut self.state.commands,
        );
    }
}

struct CommandRestoreGuard<'a, T> {
    slot: &'a mut Vec<T>,
    remaining: std::vec::IntoIter<T>,
}

impl<T> Drop for CommandRestoreGuard<'_, T> {
    fn drop(&mut self) {
        self.slot.extend(self.remaining.by_ref());
    }
}

fn spec_from_command(command: &mod_api::Command) -> CommandSpec {
    let usage = command.usage.clone();
    let mut tokens = usage.trim().trim_start_matches('/').split_whitespace();
    let name = tokens.next().unwrap_or("command").to_owned();
    let mut args = Vec::new();
    for token in tokens {
        let (required, body) =
            if let Some(inner) = token.strip_prefix('<').and_then(|t| t.strip_suffix('>')) {
                (true, inner)
            } else if let Some(inner) = token.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
                (false, inner)
            } else {
                continue;
            };
        let arg_name = body.split(':').next().unwrap_or(body);
        if !arg_name.is_empty() {
            args.push((arg_name.to_owned(), required));
        }
    }
    let mut spec = CommandSpec::new(name).usage(usage);
    for (arg_name, required) in args {
        spec = spec.arg(ArgSpec::new(arg_name, required));
    }
    spec
}

const BRIDGE_MOD_ID: &str = "sunrise-sdk-bridge";

fn arg_usage(name: &str, required: bool) -> String {
    if required {
        format!("<{name}>")
    } else {
        format!("[{name}]")
    }
}

fn spec_args_usage(spec: &CommandSpec, base: String) -> String {
    let mut usage = base;
    for arg in &spec.args {
        usage.push(' ');
        usage.push_str(&arg_usage(&arg.name, arg.required));
    }
    usage
}

fn usages_from_spec(spec: &CommandSpec, prefix: &str) -> Vec<String> {
    let base = if prefix.is_empty() {
        spec.name.clone()
    } else {
        format!("{prefix} {}", spec.name)
    };
    if prefix.is_empty() && !spec.usage.is_empty() {
        return vec![spec.usage.trim_start_matches('/').to_owned()];
    }
    if spec.subcommands.is_empty() {
        return vec![spec_args_usage(spec, base)];
    }
    let mut usages = Vec::new();
    if !spec.args.is_empty() {
        usages.push(spec_args_usage(spec, base.clone()));
    }
    for sub in &spec.subcommands {
        usages.extend(usages_from_spec(sub, &base));
    }
    usages
}

fn argument_text(argument: &mod_api::CommandArgument) -> String {
    use mod_api::CommandArgumentValue as Value;
    match &argument.value {
        Value::String(value) => {
            if value.is_empty() || value.chars().any(char::is_whitespace) {
                format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                value.clone()
            }
        }
        Value::Integer(value) => value.to_string(),
        Value::Long(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::Boolean(value) => value.to_string(),
        Value::Custom { value, .. } => value.clone(),
        _ => format!("{:?}", argument.value),
    }
}

fn export_sdk_command(
    weak: Weak<Mutex<BridgeState>>,
    usage: String,
) -> mod_api::CommandRegistration {
    let registration = mod_api::Command::new(&usage).executes(move |host, source, invocation| {
        let actor = match source {
            mod_api::CommandSource::Console { .. } => CommandActor::console(),
            mod_api::CommandSource::Player { player, .. } => {
                let id = PlayerId(player.uuid());
                CommandActor::player(PlayerRef::new(id, ""), None)
            }
            _ => {
                return Err(Box::new(mod_api::Text::literal(
                    "unsupported command source",
                )));
            }
        };
        let mut line = invocation.literals.join(" ");
        for argument in &invocation.arguments {
            let text = argument_text(argument);
            if !text.is_empty() {
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(&text);
            }
        }
        let state_arc = match weak.upgrade() {
            Some(state) => state,
            None => return Err(Box::new(mod_api::Text::literal("bridge unavailable"))),
        };
        let mut state = state_arc.lock().unwrap_or_else(|e| e.into_inner());
        let mut guard = CommandHostGuard::new(LiveServerHost::new(), &mut *state);
        let CommandHostGuard { host: live, state } = &mut guard;
        let dispatcher = live.commands();
        let mut ctx = ActiveBridgeContext::new(host, &mut **state);
        let mut sink = VecMessageSink::new();
        let outcome = dispatcher.dispatch(&actor, &mut ctx, &line, &mut sink);
        match outcome {
            Ok(CommandResult::Ok(Some(code))) => Ok(code.parse::<i32>().unwrap_or(0)),
            Ok(CommandResult::Ok(None)) => Ok(0),
            Ok(CommandResult::Error(message)) => Err(Box::new(mod_api::Text::literal(message))),
            Ok(other) => Err(Box::new(mod_api::Text::literal(format!("{other:?}")))),
            Err(err) => Err(Box::new(mod_api::Text::literal(err.to_string()))),
        }
    });
    registration
}

pub(crate) fn adapt_command(
    ctx: &mut ActiveBridgeContext<'_>,
    mod_id: &'static str,
    command: mod_api::Command,
    executor: Arc<CommandExecutor>,
) -> Result<(), String> {
    let spec = spec_from_command(&command);
    let arg_names: Vec<String> = spec.args.iter().map(|arg| arg.name.clone()).collect();
    let executor_for_sdk = Arc::clone(&executor);
    let handler: CommandHandler = Box::new(
        move |cmd_ctx: &CommandContext<'_>,
              server: &mut dyn ServerContext,
              _sink: &mut dyn MessageSink| {
            let arguments = cmd_ctx
                .args
                .iter()
                .enumerate()
                .map(|(index, raw)| {
                    let name = arg_names
                        .get(index)
                        .cloned()
                        .unwrap_or_else(|| format!("arg{}", index + 1));
                    mod_api::CommandArgument::new(
                        name,
                        mod_api::CommandArgumentValue::String(raw.clone()),
                    )
                })
                .collect();
            let (source, dimension, position, rotation, acting_player) = match cmd_ctx.actor {
                CommandActor::Console => (
                    mod_api::CommandSource::Console {
                        permission: mod_api::PermissionLevel::Owners,
                    },
                    DimensionKey::OVERWORLD,
                    [0.0, 0.0, 0.0],
                    [0.0, 0.0],
                    None,
                ),
                CommandActor::Player { player, location } => {
                    let mut is_op = false;
                    let _ = server.with_player(player.id, &mut |view| {
                        is_op = view.is_op();
                    });
                    let permission = if is_op {
                        mod_api::PermissionLevel::Owners
                    } else {
                        mod_api::PermissionLevel::All
                    };
                    let native_player = player_ref(
                        mod_api::EntityRef::new(mod_api::WorldEpoch::new(0), 0),
                        player.id.as_u128(),
                    );
                    let (dimension, position, rotation) = match location {
                        Some(location) => (
                            dimension_for(location.world.as_str()),
                            [location.x, location.y, location.z],
                            [location.yaw, location.pitch],
                        ),
                        None => (DimensionKey::OVERWORLD, [0.0, 0.0, 0.0], [0.0, 0.0]),
                    };
                    (
                        mod_api::CommandSource::Player {
                            player: native_player,
                            permission,
                        },
                        dimension,
                        position,
                        rotation,
                        Some(native_player),
                    )
                }
                _ => return CommandResult::Error("unsupported command source".to_owned()),
            };
            let mut invocation = mod_api::CommandInvocation::new(
                vec![cmd_ctx.label.to_owned()],
                arguments,
                dimension,
                position,
                rotation,
            );
            if let Some(player) = acting_player {
                invocation = invocation.with_player(player);
            }
            let mut host = BridgeHost;
            match catch_unwind(AssertUnwindSafe(|| {
                executor_for_sdk(&mut host, &source, &invocation)
            })) {
                Ok(Ok(code)) => CommandResult::Ok(Some(code.to_string())),
                Ok(Err(_)) => CommandResult::Error("native command failed".to_owned()),
                Err(_) => CommandResult::Error(format!(
                    "plugin {mod_id} panicked during command execution"
                )),
            }
        },
    );

    let mut guard = CommandHostGuard::new(LiveServerHost::new(), &mut *ctx.state);
    let outcome = {
        let mut plugin_ctx = guard.host.plugin_context(mod_id);
        plugin_ctx.register_command(spec, handler)
    };
    drop(guard);
    outcome.map_err(|err| err.to_string())
}

pub fn register_commands(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::RegisterCommandsEvent<'_>,
) {
    if !ctx.state.booted {
        ctx.state.booted = true;
        let mut guard = PluginManagerGuard::take(ctx);
        let PluginManagerGuard {
            ctx: inner_ctx,
            plugins,
        } = &mut guard;
        if let Some(plugins) = plugins.as_mut() {
            let _ = plugins.enable_all(&mut **inner_ctx);
        }
    }
    let sdk_specs = if ctx.state.sdk_commands_snapshotted {
        ctx.state.sdk_commands.clone()
    } else {
        ctx.state.sdk_commands_snapshotted = true;
        let specs = ctx.state.commands.registered_specs();
        ctx.state.sdk_commands = specs.clone();
        specs
    };
    let state_weak = ctx.bridge_state.as_ref().map(Arc::downgrade);
    let entries = std::mem::replace(&mut *event.commands, Vec::new());
    let mut guard = CommandRestoreGuard {
        slot: &mut *event.commands,
        remaining: entries.into_iter(),
    };
    while let Some(entry) = guard.remaining.next() {
        let (descriptor, executor) = split_command_registration(entry);
        let executor_for_native = Arc::clone(&executor);
        let rebuilt =
            descriptor
                .clone()
                .executes(move |host, source, invocation| {
                    match catch_unwind(AssertUnwindSafe(|| {
                        executor_for_native(host, source, invocation)
                    })) {
                        Ok(result) => result,
                        Err(_) => Err(Box::new(mod_api::Text::literal(format!(
                            "plugin {BRIDGE_MOD_ID} panicked in command"
                        )))),
                    }
                });
        if adapt_command(ctx, BRIDGE_MOD_ID, descriptor, executor).is_ok() {
            guard.slot.push(rebuilt);
        }
    }
    if let Some(weak) = state_weak {
        for spec in &sdk_specs {
            for usage in usages_from_spec(spec, "") {
                guard.slot.push(export_sdk_command(weak.clone(), usage));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BridgeState;

    struct TestHost;

    impl mod_api::Host for TestHost {}

    impl mod_api::ServerHost for TestHost {}

    mod_api::impl_host_areas!(TestHost);
    mod_api::impl_server_host_areas!(TestHost);

    #[test]
    fn native_command_is_adapted_into_sdk_dispatcher() {
        let mut state = BridgeState::default();
        let mut host = TestHost;
        let mut ctx = ActiveBridgeContext::new(&mut host, &mut state);
        let registration =
            mod_api::Command::new("ping").executes(|_, _, _| Ok::<i32, Box<mod_api::Text>>(0));
        let (command, executor) = split_command_registration(registration);
        adapt_command(&mut ctx, "demo", command, executor).unwrap();
        assert_eq!(ctx.state.commands.command_count(), 1);
    }

    #[test]
    fn sdk_command_exports_and_executes_without_duplicating_native_commands() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use mod_api::testing::FakeHost;

        let bridge = crate::BridgeMod::new();
        let handle = bridge.clone();
        let hits = Arc::new(AtomicUsize::new(0));
        {
            let mut state = handle.state();
            let live = LiveServerHost::new();
            let mut guard = CommandHostGuard::new(live, &mut *state);
            let mut plugin_ctx = guard.host.plugin_context("demo");
            let hits_for_handler = Arc::clone(&hits);
            plugin_ctx
                .register_command(
                    CommandSpec::new("sdkcmd")
                        .usage("sdkcmd <value>")
                        .arg(ArgSpec::required("value")),
                    Box::new(move |_ctx, _server, _sink| {
                        hits_for_handler.fetch_add(1, Ordering::SeqCst);
                        CommandResult::Ok(Some("7".to_owned()))
                    }),
                )
                .unwrap();
        }
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "sunrise-sdk-bridge",
            Box::new(bridge),
        )]
        .into();
        mod_api::testing::with_mods(mods, || {
            let mut host = FakeHost::new();
            let mut commands: Vec<mod_api::Answered<mod_api::CommandRegistration>> = Vec::new();
            mod_api::dispatch_register_commands(&mut host, &mut commands);
            assert_eq!(commands.len(), 1);
            assert_eq!(commands[0].mod_id, BRIDGE_MOD_ID);
            let (command, executor) = split_command_registration(commands.remove(0).answer);
            assert_eq!(command.usage, "sdkcmd <value>");
            let invocation = mod_api::CommandInvocation::new(
                vec!["sdkcmd".to_owned()],
                vec![mod_api::CommandArgument::new(
                    "value".to_owned(),
                    mod_api::CommandArgumentValue::String("hi".to_owned()),
                )],
                DimensionKey::OVERWORLD,
                [0.0, 0.0, 0.0],
                [0.0, 0.0],
            );
            let source = mod_api::CommandSource::Console {
                permission: mod_api::PermissionLevel::Owners,
            };
            assert_eq!(executor(&mut host, &source, &invocation).unwrap(), 7);
            assert_eq!(hits.load(Ordering::SeqCst), 1);

            {
                let mut state = handle.state();
                let mut fake = FakeHost::new();
                let mut ctx = ActiveBridgeContext::new(&mut fake, &mut state);
                let native = mod_api::Command::new("nativecmd")
                    .executes(|_, _, _| Ok::<i32, Box<mod_api::Text>>(0));
                let (descriptor, native_executor) = split_command_registration(native);
                adapt_command(&mut ctx, BRIDGE_MOD_ID, descriptor, native_executor).unwrap();
            }

            let mut commands: Vec<mod_api::Answered<mod_api::CommandRegistration>> = Vec::new();
            mod_api::dispatch_register_commands(&mut host, &mut commands);
            assert_eq!(commands.len(), 1);
            let (command, _) = split_command_registration(commands.remove(0).answer);
            assert_eq!(command.usage, "sdkcmd <value>");
            assert_eq!(hits.load(Ordering::SeqCst), 1);
        });
    }
}
