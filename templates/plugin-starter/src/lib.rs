//! Minimal standalone Sunrise SDK 8.1.2 plugin starter.

#![forbid(unsafe_code)]

use sunrise_plugin_sdk::prelude::*;

pub const PLUGIN_NAME: &str = "plugin_starter";
pub const COMMAND_NAME: &str = "plugin_starter";

const CONFIG_FILE: &str = "config.txt";
const DEFAULT_GREETING: &str = "Welcome to Sunrise!";
const STATE_FILE: &str = "state.txt";

#[must_use]
pub fn plugin_meta() -> PluginMeta {
    PluginMeta::new(PLUGIN_NAME, env!("CARGO_PKG_VERSION")).with_api_version(ApiVersion::new(8, 0))
}

pub struct StarterPlugin {
    meta: PluginMeta,
    greeting: String,
}

impl StarterPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self {
            meta: plugin_meta(),
            greeting: DEFAULT_GREETING.to_owned(),
        }
    }
}

impl Default for StarterPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for StarterPlugin {
    fn meta(&self) -> &PluginMeta {
        &self.meta
    }

    fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        let config = load_or_default_raw(&ctx.config(), CONFIG_FILE, DEFAULT_GREETING)?;
        self.greeting = greeting_from(&config).to_owned();

        ctx.config().save_raw(
            STATE_FILE,
            &format!("{PLUGIN_NAME} {}\n", env!("CARGO_PKG_VERSION")),
        )?;

        ctx.logger()
            .info(PLUGIN_NAME, &format!("enabled v{}", self.meta.version));

        let greeting = self.greeting.clone();
        ctx.register_command(
            CommandSpec::new(COMMAND_NAME)
                .description("Send the configured greeting followed by your text")
                .usage(format!("/{COMMAND_NAME} <text>"))
                .arg(ArgSpec::required("text")),
            Box::new(move |command, _server, sink| {
                sink.send_message(&format!("{greeting} {}", command.args.join(" ")));
                CommandResult::Ok(None)
            }),
        )?;

        let plugin = self.meta.name.clone();
        let greeting = self.greeting.clone();
        ctx.subscribe::<PlayerJoinEvent>(EventPriority::Normal, move |event, server| {
            server
                .logger()
                .info(&plugin, &format!("{} joined", event.player));
            let greeting = greeting.clone();
            server.with_player(event.player, &mut |player| {
                player.send_component(&Component::text(format!(
                    "{greeting} Welcome, {}!",
                    player.name()
                )));
            });
        });

        Ok(())
    }

    fn on_disable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        ctx.config().delete(STATE_FILE)?;
        ctx.logger().info(PLUGIN_NAME, "disabled");
        Ok(())
    }
}

fn greeting_from(config: &str) -> &str {
    config
        .lines()
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .unwrap_or(DEFAULT_GREETING)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_plugin_sdk::actor::VecMessageSink;

    fn enable(host: &mut LiveServerHost) -> PluginManager {
        let mut manager = PluginManager::new();
        assert!(manager.register(Box::new(StarterPlugin::new())).is_ok());
        assert!(manager.enable_plugin(PLUGIN_NAME, host).is_ok());
        manager
    }

    #[test]
    fn meta_negotiates_api_version() {
        let meta = plugin_meta();
        assert_eq!(meta.name, PLUGIN_NAME);
        assert_eq!(meta.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(meta.api_version, Some(ApiVersion::new(8, 0)));
        assert!(ApiVersion::new(8, 0).is_compatible_with(CURRENT_API_VERSION));
    }

    #[test]
    fn enable_registers_command_and_disable_cleans_up() -> SdkResult<()> {
        let mut host = LiveServerHost::new();
        host.server_mut().set_data_dir("srv/plugins");

        let mut manager = enable(&mut host);
        assert_eq!(manager.state(PLUGIN_NAME), Some(&PluginState::Enabled));
        assert_eq!(host.commands().command_count(), 1);
        assert_eq!(
            host.server()
                .config()
                .load_raw("plugin_starter/state.txt")?
                .as_deref(),
            Some(format!("{PLUGIN_NAME} {}\n", env!("CARGO_PKG_VERSION")).as_str())
        );

        let commands = std::mem::take(host.commands_mut());
        let mut sink = VecMessageSink::new();
        let dispatch = commands.dispatch(
            &CommandActor::console(),
            &mut host,
            &format!("/{COMMAND_NAME} hello"),
            &mut sink,
        );
        assert_eq!(dispatch.ok(), Some(CommandResult::Ok(None)));
        assert_eq!(sink.messages(), [format!("{DEFAULT_GREETING} hello")]);

        *host.commands_mut() = commands;
        assert!(manager.disable_plugin(PLUGIN_NAME, &mut host).is_ok());
        assert_eq!(manager.state(PLUGIN_NAME), Some(&PluginState::Disabled));
        assert_eq!(host.commands().command_count(), 0);
        assert_eq!(
            host.server()
                .config()
                .load_raw("plugin_starter/state.txt")?,
            None
        );

        Ok(())
    }

    #[test]
    fn custom_greeting_comes_from_config_store() -> SdkResult<()> {
        let mut host = LiveServerHost::new();
        host.server_mut().set_data_dir("srv/plugins");
        host.server_mut()
            .config_mut()
            .save_raw("plugin_starter/config.txt", "Hello from config\n")?;

        let mut manager = enable(&mut host);
        let commands = std::mem::take(host.commands_mut());
        let mut sink = VecMessageSink::new();
        let dispatch = commands.dispatch(
            &CommandActor::console(),
            &mut host,
            &format!("/{COMMAND_NAME} hello"),
            &mut sink,
        );
        assert_eq!(dispatch.ok(), Some(CommandResult::Ok(None)));
        assert_eq!(sink.messages(), ["Hello from config hello"]);

        *host.commands_mut() = commands;
        assert!(manager.disable_plugin(PLUGIN_NAME, &mut host).is_ok());
        Ok(())
    }
}
