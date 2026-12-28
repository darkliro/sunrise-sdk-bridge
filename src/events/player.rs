//! Player lifecycle event bridge hooks.

use std::panic::{AssertUnwindSafe, catch_unwind};

use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::event::{dispatch_event, dispatch_event_observe};
use sunrise_plugin_sdk::events::player::{
    AsyncChatEvent, AsyncPlayerPreLoginEvent, LoginResult, PlayerCommandPreprocessEvent,
    PlayerGameModeChangeEvent, PlayerJoinEvent, PlayerKickEvent, PlayerMoveEvent, PlayerQuitEvent,
    PlayerRespawnEvent, PlayerTeleportEvent, TeleportCause,
};
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::provenance::ActorProvenanceHost;
use sunrise_plugin_sdk::spatial::Location;

use crate::host::worlds::world_id_for;
use crate::runtime::ActiveBridgeContext;
use crate::views::{mod_game_mode_to_sdk, sdk_game_mode_to_mod};

fn plain_text_from_mod_text(text: &mod_api::Text) -> String {
    let mut out = String::new();
    match &text.content {
        mod_api::text::TextContent::Literal(value) => out.push_str(value),
        mod_api::text::TextContent::Translatable { key, fallback, .. } => {
            out.push_str(fallback.as_deref().unwrap_or(key))
        }
        mod_api::text::TextContent::Keybind(key) => out.push_str(key),
        mod_api::text::TextContent::Selector { pattern, .. } => out.push_str(pattern),
        mod_api::text::TextContent::Score { name, .. } => out.push_str(name),
        mod_api::text::TextContent::Nbt { path, .. } => out.push_str(path),
        mod_api::text::TextContent::Object(_) => {}
    }
    for child in &text.children {
        out.push_str(&plain_text_from_mod_text(child));
    }
    out
}

fn dispatch_player_join(ctx: &mut ActiveBridgeContext<'_>, player: PlayerId) {
    let mut event = PlayerJoinEvent {
        player,
        join_message: None,
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event_observe(ctx, &mut event);
    }));
}

pub fn on_player_login(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PlayerLoginEvent<'_>,
) {
    let initial_reason = event.reason.as_ref().map(plain_text_from_mod_text);
    let mut sdk_event = AsyncPlayerPreLoginEvent {
        player: PlayerId::new(event.player),
        name: event.name.to_owned(),
        result: if event.cancelled {
            LoginResult::KickOther
        } else {
            LoginResult::Allowed
        },
        kick_message: initial_reason
            .map(Component::text)
            .unwrap_or_else(Component::empty),
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event_observe(ctx, &mut sdk_event);
    }));
    event.cancelled = sdk_event.result != LoginResult::Allowed;
    let reason = sdk_event.kick_message.to_plain_text();
    if !reason.is_empty() {
        *event.reason = Some(mod_api::Text::literal(reason));
    }
}

pub fn on_player_logged_in(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PlayerLoggedInEvent<'_>,
) {
    let player = PlayerId::new(event.player);
    dispatch_player_join(ctx, player);
    let _ = ctx.state.aux.profile.on_player_join(player, event.name);
    ctx.state.aux.provenance.register_player(player);
    ctx.state.aux.inventory_tx.on_player_join(player);
    ctx.state.aux.chat.enable_chat(player);
    let crate::runtime::ActiveBridgeContext { host, state, .. } = ctx;
    if let crate::runtime::BridgeHost::Server(server) = host {
        let _ = state.aux.profile.load_from_native(&**server, player);
    }
}

pub fn on_player_logged_out(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PlayerLoggedOutEvent<'_>,
) {
    let player = PlayerId::new(event.player);
    let mut sdk_event = PlayerQuitEvent {
        player,
        quit_message: None,
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event_observe(ctx, &mut sdk_event);
    }));
    ctx.state.aux.display.cleanup_player(player);
    ctx.state.aux.effect.cleanup_player(player);
    ctx.state.aux.hologram.cleanup_player(player);
    ctx.state.aux.feedback.cleanup_player(player);
    ctx.state.aux.chat.clear_player(player);
    ctx.state.aux.provenance.clear_provenance();
    ctx.state.aux.inventory_tx.on_player_quit(player);
    let _ = ctx.state.aux.profile.on_player_quit(player);
}

pub fn on_player_kicked(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PlayerKickedEvent<'_>,
) {
    let mut sdk_event = PlayerKickEvent {
        player: PlayerId::new(event.player),
        reason: Component::text(event.reason),
        leave_message: None,
        cancelled: false,
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event(ctx, &mut sdk_event);
    }));
}

pub fn on_server_chat(ctx: &mut ActiveBridgeContext<'_>, event: &mut mod_api::ServerChatEvent<'_>) {
    let message = crate::host::chat::mod_text_to_component(event.message);
    let mut sdk_event = AsyncChatEvent {
        player: PlayerId::new(event.player),
        original_message: message.clone(),
        message,
        viewers: Vec::new(),
        renderer: None,
        cancelled: event.cancelled,
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event(ctx, &mut sdk_event);
    }));
    event.cancelled = sdk_event.cancelled;
    if sdk_event.message != sdk_event.original_message {
        *event.message = crate::host::chat::component_to_mod_text(&sdk_event.message);
    }
}

pub fn on_player_command(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PlayerCommandEvent<'_, '_>,
) {
    let mut sdk_event = PlayerCommandPreprocessEvent {
        player: PlayerId::new(event.player),
        message: event.command.to_owned(),
        cancelled: event.cancelled,
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event(ctx, &mut sdk_event);
    }));
    event.cancelled = sdk_event.cancelled;
}

pub fn on_player_move(ctx: &mut ActiveBridgeContext<'_>, event: &mut mod_api::PlayerMoveEvent) {
    let world = {
        let host = ctx.host();
        host.player(event.player)
            .and_then(|player| player.body(&*host))
            .and_then(|body| body.entity().level(&*host))
            .map(|level| world_id_for(level.dimension_id()))
            .unwrap_or_else(|| world_id_for("minecraft:overworld"))
    };
    let mut sdk_event = PlayerMoveEvent {
        player: PlayerId::new(event.player),
        from: Location::new(
            world.clone(),
            event.from[0],
            event.from[1],
            event.from[2],
            event.from_rotation[0],
            event.from_rotation[1],
        ),
        to: Location::new(
            world,
            event.to[0],
            event.to[1],
            event.to[2],
            event.to_rotation[0],
            event.to_rotation[1],
        ),
        cancelled: event.cancelled,
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event(ctx, &mut sdk_event);
    }));
    event.cancelled = sdk_event.cancelled;
}

pub fn on_player_teleported(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PlayerTeleportedEvent<'_>,
) {
    let world = world_id_for(event.dimension);
    let mut sdk_event = PlayerTeleportEvent {
        player: PlayerId::new(event.player),
        from: Location::at(world.clone(), event.from[0], event.from[1], event.from[2]),
        to: Location::at(world, event.to[0], event.to[1], event.to[2]),
        cause: TeleportCause::Command,
        cancelled: false,
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event(ctx, &mut sdk_event);
    }));
}

pub fn on_player_respawned(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PlayerRespawnedEvent<'_>,
) {
    let (world, pos, rotation) = {
        let host = ctx.host();
        match host
            .player(event.player)
            .and_then(|player| player.body(&*host))
        {
            Some(body) => {
                let entity = body.entity();
                let world = entity
                    .level(&*host)
                    .map(|level| world_id_for(level.dimension_id()))
                    .unwrap_or_else(|| world_id_for("minecraft:overworld"));
                let pos = entity.position(&*host).unwrap_or([0.0; 3]);
                let rotation = entity.rotation(&*host).unwrap_or([0.0; 2]);
                (world, pos, rotation)
            }
            None => (world_id_for("minecraft:overworld"), [0.0; 3], [0.0; 2]),
        }
    };
    let mut sdk_event = PlayerRespawnEvent {
        player: PlayerId::new(event.player),
        respawn_location: Location::new(world, pos[0], pos[1], pos[2], rotation[0], rotation[1]),
        is_bed_spawn: false,
        is_anchor_spawn: false,
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event_observe(ctx, &mut sdk_event);
    }));
}

pub fn on_player_game_mode_changed(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PlayerGameModeChangedEvent<'_>,
) {
    let mut sdk_event = PlayerGameModeChangeEvent {
        player: PlayerId::new(event.player),
        new_game_mode: mod_game_mode_to_sdk(*event.to),
        cancelled: event.cancelled,
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event(ctx, &mut sdk_event);
    }));
    *event.to = sdk_game_mode_to_mod(sdk_event.new_game_mode);
    event.cancelled = sdk_event.cancelled;
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use sunrise_plugin_sdk::event::EventPriority;
    use sunrise_plugin_sdk::live_host::LiveServerHost;

    use super::*;
    use crate::BridgeState;

    struct TestHost;

    impl mod_api::Host for TestHost {}

    impl mod_api::ServerHost for TestHost {}

    mod_api::impl_host_areas!(TestHost);
    mod_api::impl_server_host_areas!(TestHost);

    #[test]
    fn player_login_dispatches_join_event() {
        let mut state = BridgeState::default();
        let owner_host = LiveServerHost::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        let owner = owner_host.event_owner("demo");
        let _sub = state.event_bus.subscribe(
            owner,
            EventPriority::Normal,
            move |event: &mut PlayerJoinEvent, _| {
                if event.player == PlayerId(7) {
                    counter.fetch_add(1, Ordering::SeqCst);
                }
            },
        );
        let mut host = TestHost;
        let mut ctx = ActiveBridgeContext::new(&mut host, &mut state);
        dispatch_player_join(&mut ctx, PlayerId(7));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn panicking_plugin_does_not_stop_siblings() {
        let mut state = BridgeState::default();
        let owner_host = LiveServerHost::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let bad_owner = owner_host.event_owner("bad");
        let _bad = state.event_bus.subscribe(
            bad_owner,
            EventPriority::Lowest,
            |_: &mut PlayerJoinEvent, _| {
                panic!("boom");
            },
        );
        let good_owner = owner_host.event_owner("good");
        let good_counter = Arc::clone(&hits);
        let _good = state.event_bus.subscribe(
            good_owner,
            EventPriority::Highest,
            move |_: &mut PlayerJoinEvent, _| {
                good_counter.fetch_add(1, Ordering::SeqCst);
            },
        );
        let mut host = TestHost;
        let mut ctx = ActiveBridgeContext::new(&mut host, &mut state);
        dispatch_player_join(&mut ctx, PlayerId(9));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}
