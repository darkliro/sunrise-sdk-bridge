//! Command registration bridge hooks.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use mod_api::__private::{CommandExecutor, split_command_registration};
use mod_api::DimensionKey;
use sunrise_plugin_sdk::actor::MessageSink;
use sunrise_plugin_sdk::command::{ArgSpec, CommandContext, CommandHandler, CommandSpec};
use sunrise_plugin_sdk::live_host::LiveServerHost;
use sunrise_plugin_sdk::plugin::CommandResult;
use sunrise_plugin_sdk::server::{CommandHost, ServerContext};

use crate::ActiveBridgeContext;

struct BridgeHost;

impl mod_api::Host for BridgeHost {}

impl mod_api::ServerHost for BridgeHost {}

mod_api::impl_host_areas!(BridgeHost);
mod_api::impl_server_host_areas!(BridgeHost);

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
    let executor_for_sdk = Arc::clone(&executor);
    let handler: CommandHandler = Box::new(
        move |cmd_ctx: &CommandContext<'_>,
              _server: &mut dyn ServerContext,
              _sink: &mut dyn MessageSink| {
            let source = mod_api::CommandSource::Console {
                permission: mod_api::PermissionLevel::All,
            };
            let invocation = mod_api::CommandInvocation::new(
                vec![cmd_ctx.label.to_owned()],
                Vec::new(),
                DimensionKey::OVERWORLD,
                [0.0, 0.0, 0.0],
                [0.0, 0.0],
            );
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

    let mut host = LiveServerHost::new();
    std::mem::swap(
        CommandHost::commands_mut(&mut host),
        &mut ctx.state.commands,
    );
    let outcome = {
        let mut plugin_ctx = host.plugin_context(mod_id);
        plugin_ctx.register_command(spec, handler)
    };
    std::mem::swap(
        CommandHost::commands_mut(&mut host),
        &mut ctx.state.commands,
    );
    outcome.map_err(|err| err.to_string())
}

pub fn register_commands(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::RegisterCommandsEvent<'_>,
) {
    let entries = std::mem::take(&mut *event.commands);
    for entry in entries {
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
            event.commands.push(rebuilt);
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
