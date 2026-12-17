//! World lookup and border seams for the bridge host.

use sunrise_plugin_sdk::environment::WorldBorder;
use sunrise_plugin_sdk::identity::WorldId;

pub(crate) fn world_id_for(dimension: &str) -> WorldId {
    WorldId::new(dimension).unwrap_or_else(|_| {
        WorldId::new("minecraft:overworld").expect("fallback world id is always valid")
    })
}

pub(crate) fn default_world_border() -> WorldBorder {
    WorldBorder::new(0.0, 0.0, 59_999_968.0, 0.2, 5.0, 5, 15)
        .expect("default world border values are valid")
}

pub(crate) fn world_ids() -> Vec<WorldId> {
    Vec::new()
}
