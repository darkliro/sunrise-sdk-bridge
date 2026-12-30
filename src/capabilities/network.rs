//! Bridge host adapter for plugin messaging channels.

use std::collections::BTreeMap;

use mod_api::ServerHost;
use sunrise_plugin_sdk::capabilities::HostTeardownToken;
use sunrise_plugin_sdk::error::{ScheduleError, SdkError, SdkResult};
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::network::{
    NetworkEngine, NetworkHost, NetworkOwner, PlayerTransfer, PluginMessage,
};
use sunrise_plugin_sdk::plugin::owner_generation_ceiling;

pub struct BridgeNetworkHost {
    engine: NetworkEngine,
    channel_owners: BTreeMap<String, NetworkOwner>,
    revoked_before: BTreeMap<String, u64>,
}

impl Default for BridgeNetworkHost {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeNetworkHost {
    pub fn new() -> Self {
        Self {
            engine: NetworkEngine::new(),
            channel_owners: BTreeMap::new(),
            revoked_before: BTreeMap::new(),
        }
    }

    pub fn engine(&self) -> &NetworkEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut NetworkEngine {
        &mut self.engine
    }

    pub fn channel_owner(&self, channel: &str) -> Option<&str> {
        self.engine.channel_owner(channel)
    }

    pub fn is_channel_registered(&self, channel: &str) -> bool {
        self.engine.is_channel_registered(channel)
    }

    pub fn registered_channels(&self) -> Vec<String> {
        self.engine.registered_channels()
    }

    pub fn channels_for(&self, plugin: &str) -> Vec<String> {
        self.engine.channels_for(plugin)
    }

    pub fn sent_messages(&self) -> &[PluginMessage] {
        self.engine.sent_messages()
    }

    pub fn take_sent_messages(&mut self) -> Vec<PluginMessage> {
        self.engine.take_sent_messages()
    }

    pub fn transfers(&self) -> &[PlayerTransfer] {
        self.engine.transfers()
    }

    pub fn take_transfers(&mut self) -> Vec<PlayerTransfer> {
        self.engine.take_transfers()
    }

    /// Forwards queued plugin messages to online players through the native payload API and
    /// applies queued player transfers through the native `/transfer` command.
    pub fn flush_to(&mut self, host: &mut dyn ServerHost) -> usize {
        let messages = self.take_sent_messages();
        let mut forwarded = 0;
        for message in messages {
            if crate::host::feedback::send_plugin_message(
                host,
                message.player,
                &message.channel,
                &message.data,
            )
            .is_ok()
            {
                forwarded += 1;
            }
        }
        let transfers = self.take_transfers();
        for transfer in transfers {
            if apply_transfer(host, &transfer) {
                forwarded += 1;
            }
        }
        forwarded
    }

    /// Removes every channel owned by `plugin` and revokes its generation.
    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        self.revoked_before
            .insert(plugin.to_owned(), owner_generation_ceiling());
        let channels = self.engine.channels_for(plugin);
        let mut removed = 0;
        for channel in channels {
            if let Some(owner) = self.channel_owners.remove(&channel)
                && self.engine.unregister_channel(&owner, &channel).is_ok()
            {
                removed += 1;
            }
        }
        removed
    }

    fn ensure_owner(&self, owner: &NetworkOwner) -> SdkResult<()> {
        if self
            .revoked_before
            .get(owner.plugin_name())
            .is_some_and(|cutoff| owner.generation() <= *cutoff)
        {
            return Err(SdkError::Schedule(ScheduleError::OwnerRevoked));
        }
        Ok(())
    }
}

impl NetworkHost for BridgeNetworkHost {
    fn register_channel(&mut self, owner: &NetworkOwner, channel: &str) -> SdkResult<()> {
        self.ensure_owner(owner)?;
        self.engine.register_channel(owner, channel)?;
        self.channel_owners
            .insert(channel.to_owned(), owner.clone());
        Ok(())
    }

    fn unregister_channel(&mut self, owner: &NetworkOwner, channel: &str) -> SdkResult<()> {
        self.ensure_owner(owner)?;
        self.engine.unregister_channel(owner, channel)?;
        self.channel_owners.remove(channel);
        Ok(())
    }

    fn send_plugin_message(
        &mut self,
        owner: &NetworkOwner,
        player: PlayerId,
        channel: &str,
        data: &[u8],
    ) -> SdkResult<()> {
        self.ensure_owner(owner)?;
        self.engine
            .send_plugin_message(owner, player, channel, data)
    }

    fn transfer_player(
        &mut self,
        owner: &NetworkOwner,
        player: PlayerId,
        host: &str,
    ) -> SdkResult<()> {
        self.ensure_owner(owner)?;
        self.engine.transfer_player(owner, player, host)
    }

    fn unregister_plugin_channels(&mut self, _token: &HostTeardownToken, plugin: &str) -> usize {
        self.cleanup_plugin(plugin)
    }
}

fn resolve_player(host: &dyn ServerHost, player: PlayerId) -> Option<mod_api::PlayerRef> {
    host.player(player.as_u128()).or_else(|| {
        host.players()
            .server_players()
            .into_iter()
            .find(|candidate| candidate.uuid() == player.as_u128())
    })
}

fn parse_transfer_target(target: &str) -> Option<(&str, u16)> {
    let target = target.trim();
    if target.is_empty() || target.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some(rest) = target.strip_prefix('[') {
        let (hostname, suffix) = rest.split_once("]:")?;
        let port = suffix.parse::<u16>().ok()?;
        if hostname.is_empty() || port == 0 {
            return None;
        }
        return Some((hostname, port));
    }
    if let Some((hostname, port)) = target.rsplit_once(':')
        && !hostname.contains(':')
    {
        let port = port.parse::<u16>().ok()?;
        if hostname.is_empty() || port == 0 {
            return None;
        }
        return Some((hostname, port));
    }
    Some((target, 25565))
}

fn command_safe(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|c| !c.is_whitespace() && !c.is_control())
}

fn apply_transfer(host: &mut dyn ServerHost, transfer: &PlayerTransfer) -> bool {
    let Some(native_player) = resolve_player(&*host, transfer.player) else {
        return false;
    };
    let Some(name) = native_player.name(&*host).map(str::to_owned) else {
        return false;
    };
    let Some((hostname, port)) = parse_transfer_target(&transfer.host) else {
        return false;
    };
    if !command_safe(hostname) || !command_safe(&name) {
        return false;
    }
    let command = format!("transfer {hostname} {port} {name}");
    host.commands().run_command(&command)
}
