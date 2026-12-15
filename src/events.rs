//! Server tick bridge hooks.

use std::panic::{AssertUnwindSafe, catch_unwind};

use sunrise_plugin_sdk::event::dispatch_event_observe;
use sunrise_plugin_sdk::events::player::PlayerJoinEvent;
use sunrise_plugin_sdk::events::server::PluginDisableEvent;
use sunrise_plugin_sdk::identity::PlayerId;

use crate::ActiveBridgeContext;

pub fn on_player_login(ctx: &mut ActiveBridgeContext<'_>, player: PlayerId) {
    let mut event = PlayerJoinEvent {
        player,
        join_message: None,
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event_observe(ctx, &mut event);
    }));
}

pub fn on_player_logged_in(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PlayerLoggedInEvent<'_>,
) {
    on_player_login(ctx, PlayerId(event.player));
}

pub fn on_server_tick(ctx: &mut ActiveBridgeContext<'_>, event: &mut mod_api::ServerTickEvent<'_>) {
    if !ctx.state.booted {
        ctx.state.booted = true;
        let mut guard = crate::PluginManagerGuard::take(ctx);
        let crate::PluginManagerGuard {
            ctx: inner_ctx,
            plugins,
        } = &mut guard;
        if let Some(plugins) = plugins.as_mut() {
            let _ = plugins.enable_all(&mut **inner_ctx);
        }
    }
    if matches!(&event.phase, mod_api::ServerTickPhase::ServerTickEnd { .. }) {
        ctx.state.scheduler.tick();
    }
}

pub fn on_server_stopping(
    ctx: &mut ActiveBridgeContext<'_>,
    _event: &mut mod_api::ServerStoppingEvent,
) {
    let names: Vec<String> = ctx
        .state
        .plugins
        .enabled_plugins()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let mut guard = crate::PluginManagerGuard::take(ctx);
    let crate::PluginManagerGuard {
        ctx: inner_ctx,
        plugins,
    } = &mut guard;
    for name in names {
        let mut event = PluginDisableEvent::new(name.clone());
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _ = dispatch_event_observe(&mut **inner_ctx, &mut event);
        }));
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Some(plugins) = plugins.as_mut() {
                let _ = plugins.disable_plugin(&name, &mut **inner_ctx);
            }
        }));
    }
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
        on_player_login(&mut ctx, PlayerId(7));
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
        on_player_login(&mut ctx, PlayerId(9));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}
