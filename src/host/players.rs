//! Player discovery seams for the bridge host.

use mod_api::{Host, PlayerRef as ModPlayerRef, ServerHost};
use sunrise_plugin_sdk::entity::EntityId;
use sunrise_plugin_sdk::identity::{PlayerId, PlayerRef};
use sunrise_plugin_sdk::player::Player;

use crate::views::PlayerView;

/// Isolates native `PlayerRef` body lookup so the post-`#8317` `PlayerBodyRef` migration changes only this adapter.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct NativePlayerHandle {
    player: ModPlayerRef,
}

impl NativePlayerHandle {
    pub(crate) fn new(player: ModPlayerRef) -> Self {
        Self { player }
    }

    pub(crate) fn resolve(host: &dyn ServerHost, id: PlayerId) -> Option<Self> {
        resolve_player(host, id).map(Self::new)
    }

    pub(crate) fn player(self) -> ModPlayerRef {
        self.player
    }

    pub(crate) fn body(self, host: &dyn Host) -> Option<mod_api::PlayerBodyRef> {
        self.player.body(host)
    }

    pub(crate) fn uuid(self) -> PlayerId {
        PlayerId::new(self.player.uuid())
    }

    pub(crate) fn native_entity_id(self, host: &dyn Host) -> Option<u32> {
        self.player.body(host).map(|body| body.id().get())
    }

    pub(crate) fn matches_entity(self, host: &dyn Host, entity_id: EntityId) -> bool {
        self.native_entity_id(host)
            .is_some_and(|id| u64::from(id) == entity_id.as_u64())
    }

    pub(crate) fn to_sdk(self, host: &dyn Host) -> PlayerRef {
        let name = self.player.name(host).unwrap_or("").to_owned();
        PlayerRef::new(self.uuid(), name)
    }
}

fn resolve_player(host: &dyn ServerHost, id: PlayerId) -> Option<ModPlayerRef> {
    host.player(id.as_u128()).or_else(|| {
        host.players()
            .server_players()
            .into_iter()
            .find(|player| player.uuid() == id.as_u128())
    })
}

pub(crate) fn online_players(host: &dyn ServerHost) -> Vec<PlayerRef> {
    host.players()
        .server_players()
        .into_iter()
        .map(|player| NativePlayerHandle::new(player).to_sdk(host))
        .collect()
}

pub(crate) fn online_player_ids(host: &dyn ServerHost) -> Vec<PlayerId> {
    host.players()
        .server_players()
        .into_iter()
        .map(|player| PlayerId::new(player.uuid()))
        .collect()
}

pub(crate) fn player_by_name(host: &dyn ServerHost, name: &str) -> Option<PlayerId> {
    host.players()
        .player_by_name(name)
        .map(|player| PlayerId::new(player.uuid()))
}

pub(crate) fn player_by_entity(host: &dyn ServerHost, entity_id: EntityId) -> Option<PlayerId> {
    host.players()
        .server_players()
        .into_iter()
        .find_map(|player| {
            let handle = NativePlayerHandle::new(player);
            handle
                .matches_entity(&*host, entity_id)
                .then(|| handle.uuid())
        })
}

pub(crate) fn with_player(
    host: &mut dyn ServerHost,
    id: PlayerId,
    f: &mut dyn FnMut(&mut dyn Player),
) -> bool {
    let Some(handle) = NativePlayerHandle::resolve(&*host, id) else {
        return false;
    };
    let Some(mut view) = PlayerView::new(host, handle.player()) else {
        return false;
    };
    f(&mut view);
    true
}
