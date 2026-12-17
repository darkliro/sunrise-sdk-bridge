//! Permission provider seam for the bridge host.

use std::collections::BTreeMap;

use mod_api::PermissionLevel;
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::permission::{MapPermissionProvider, PermissionProvider, Tristate};

#[derive(Clone, Debug)]
pub struct BridgePermissionProvider {
    overrides: MapPermissionProvider,
    native_levels: BTreeMap<PlayerId, PermissionLevel>,
    op_threshold: PermissionLevel,
}

impl Default for BridgePermissionProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgePermissionProvider {
    pub fn new() -> Self {
        Self {
            overrides: MapPermissionProvider::new(),
            native_levels: BTreeMap::new(),
            op_threshold: PermissionLevel::Gamemasters,
        }
    }

    pub fn with_op_threshold(mut self, threshold: PermissionLevel) -> Self {
        self.op_threshold = threshold;
        self
    }

    pub fn op_threshold(&self) -> PermissionLevel {
        self.op_threshold
    }

    pub fn set_op_threshold(&mut self, threshold: PermissionLevel) {
        self.op_threshold = threshold;
    }

    pub fn set(&mut self, player: PlayerId, node: impl Into<String>, state: Tristate) {
        self.overrides.set(player, node, state);
    }

    pub fn set_permission(&mut self, player: PlayerId, node: impl Into<String>, allowed: bool) {
        self.overrides.set(player, node, Tristate::from(allowed));
    }

    pub fn remove(&mut self, player: PlayerId, node: &str) -> Option<Tristate> {
        self.overrides.remove(player, node)
    }

    pub fn clear(&mut self) {
        self.overrides.clear();
    }

    pub fn sync_native_op_level(&mut self, player: PlayerId, level: PermissionLevel) {
        self.native_levels.insert(player, level);
    }

    pub fn clear_native_op_level(&mut self, player: PlayerId) {
        self.native_levels.remove(&player);
    }

    pub fn native_op_level(&self, player: PlayerId) -> Option<PermissionLevel> {
        self.native_levels.get(&player).copied()
    }

    pub fn is_op(&self, player: PlayerId) -> bool {
        self.native_op_level(player)
            .is_some_and(|level| level >= self.op_threshold)
    }
}

impl PermissionProvider for BridgePermissionProvider {
    fn check_permission(&self, player: PlayerId, node: &str) -> Tristate {
        match self.overrides.check_permission(player, node) {
            Tristate::True => Tristate::True,
            Tristate::False => Tristate::False,
            Tristate::Undefined => Tristate::from(self.is_op(player)),
            _ => Tristate::False,
        }
    }
}
