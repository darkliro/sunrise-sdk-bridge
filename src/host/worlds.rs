//! World lookup and border seams for the bridge host.

use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU8, Ordering};

use mod_api::ServerHost;
use sunrise_plugin_sdk::environment::WorldBorder;
use sunrise_plugin_sdk::identity::WorldId;
use sunrise_plugin_sdk::server::TickPhase;
use sunrise_plugin_sdk::world::{ContainerWorld, World};

use crate::views::WorldView;

pub(crate) fn world_id_for(dimension: &str) -> WorldId {
    WorldId::new(dimension).unwrap_or_else(|_| {
        WorldId::new("minecraft:overworld").expect("fallback world id is always valid")
    })
}

pub(crate) fn default_world_border() -> WorldBorder {
    WorldBorder::new(0.0, 0.0, 59_999_968.0, 0.2, 5.0, 5, 15)
        .expect("default world border values are valid")
}

pub(crate) fn level_for_world(host: &dyn ServerHost, id: &WorldId) -> Option<mod_api::LevelRef> {
    if let Some(level) = host.level(id.as_str()) {
        return Some(level);
    }
    if !id.as_str().contains(':') {
        let namespaced = format!("minecraft:{}", id.as_str());
        if let Some(level) = host.level(&namespaced) {
            return Some(level);
        }
    }
    let mut found = None;
    let _ = host.levels().visit_levels(&mut |level| {
        if world_id_for(level.dimension_id()) == *id {
            found = Some(level);
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    found
}

pub(crate) fn world_ids(host: &dyn ServerHost) -> Vec<WorldId> {
    let mut ids = Vec::new();
    let _ = host.levels().visit_levels(&mut |level| {
        let id = world_id_for(level.dimension_id());
        if !ids.contains(&id) {
            ids.push(id);
        }
        ControlFlow::Continue(())
    });
    ids
}

pub(crate) fn with_world(
    host: &mut dyn ServerHost,
    id: &WorldId,
    f: &mut dyn FnMut(&mut dyn World),
) -> bool {
    let Some(level) = level_for_world(&*host, id) else {
        return false;
    };
    let mut view = WorldView::new(host, level);
    f(&mut view);
    true
}

pub(crate) fn with_container_world(
    host: &mut dyn ServerHost,
    id: &WorldId,
    f: &mut dyn FnMut(&mut dyn ContainerWorld),
) -> bool {
    let Some(level) = level_for_world(&*host, id) else {
        return false;
    };
    let mut view = WorldView::new(host, level);
    f(&mut view);
    true
}

static TICK_PHASE: AtomicU8 = AtomicU8::new(0);

pub(crate) fn tick_phase() -> TickPhase {
    match TICK_PHASE.load(Ordering::Relaxed) {
        1 => TickPhase::PreTick,
        2 => TickPhase::Tick,
        3 => TickPhase::PostTick,
        _ => TickPhase::Idle,
    }
}

pub(crate) fn set_tick_phase(phase: TickPhase) {
    let code = match phase {
        TickPhase::PreTick => 1,
        TickPhase::Tick => 2,
        TickPhase::PostTick => 3,
        _ => 0,
    };
    TICK_PHASE.store(code, Ordering::Relaxed);
}
