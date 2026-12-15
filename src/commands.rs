//! Command registration bridge hooks.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use mod_api::__private::{CommandExecutor, game::player_ref, split_command_registration};
use mod_api::DimensionKey;
use sunrise_plugin_sdk::actor::{CommandActor, MessageSink};
use sunrise_plugin_sdk::command::{
    ArgSpec, CommandContext, CommandDispatcher, CommandHandler, CommandSpec,
};
use sunrise_plugin_sdk::live_host::LiveServerHost;
use sunrise_plugin_sdk::plugin::CommandResult;
use sunrise_plugin_sdk::server::{CommandHost, ServerContext};

use crate::ActiveBridgeContext;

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
    commands: &'a mut CommandDispatcher,
}

impl<'a> CommandHostGuard<'a> {
    fn new(mut host: LiveServerHost, commands: &'a mut CommandDispatcher) -> Self {
        std::mem::swap(CommandHost::commands_mut(&mut host), commands);
        Self { host, commands }
    }
}

impl Drop for CommandHostGuard<'_> {
    fn drop(&mut self) {
        std::mem::swap(CommandHost::commands_mut(&mut self.host), self.commands);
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

    let mut guard = CommandHostGuard::new(LiveServerHost::new(), &mut ctx.state.commands);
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
}
