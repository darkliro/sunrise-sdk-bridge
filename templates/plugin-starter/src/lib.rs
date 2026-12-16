//! Minimal standalone Sunrise SDK 8.1.2 plugin starter.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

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
    state_file: Option<PathBuf>,
}

impl StarterPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self {
            meta: plugin_meta(),
            greeting: DEFAULT_GREETING.to_owned(),
            state_file: None,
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

        let data_dir = ctx.data_dir();
        let state_file = data_dir.join(STATE_FILE);
        fs::create_dir_all(&data_dir).map_err(|err| io_error("create", &data_dir, err))?;
        fs::write(
            &state_file,
            format!("{PLUGIN_NAME} {}\n", env!("CARGO_PKG_VERSION")),
        )
        .map_err(|err| io_error("write", &state_file, err))?;
        self.state_file = Some(state_file);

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
        if let Some(state_file) = self.state_file.take() {
            match fs::remove_file(&state_file) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(io_error("remove", &state_file, err)),
            }
            if let Some(data_dir) = state_file.parent() {
                let _ = fs::remove_dir(data_dir);
            }
        }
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

fn io_error(action: &str, path: &Path, err: std::io::Error) -> SdkError {
    SdkError::PluginError(format!("failed to {action} {}: {err}", path.display()))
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

    fn scratch_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "sunrise-{PLUGIN_NAME}-test-{label}-{}",
            std::process::id()
        ))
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
    fn enable_registers_command_and_disable_cleans_up() {
        let data_dir = scratch_dir("lifecycle");
        let _ = fs::remove_dir_all(&data_dir);

        let mut host = LiveServerHost::new();
        host.server_mut().set_data_dir(&data_dir);

        let mut manager = enable(&mut host);
        assert_eq!(manager.state(PLUGIN_NAME), Some(&PluginState::Enabled));
        assert_eq!(host.commands().command_count(), 1);
        assert!(data_dir.join(PLUGIN_NAME).join(STATE_FILE).is_file());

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
        assert!(!data_dir.join(PLUGIN_NAME).join(STATE_FILE).exists());

        let _ = fs::remove_dir_all(&data_dir);
    }
}
