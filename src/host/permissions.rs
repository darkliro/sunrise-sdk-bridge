//! Permission provider seam for the bridge host.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use mod_api::PermissionLevel;
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::permission::{MapPermissionProvider, PermissionProvider, Tristate};

#[derive(Clone, Debug)]
pub(crate) struct NativeLevelsHandle {
    levels: Arc<Mutex<BTreeMap<PlayerId, PermissionLevel>>>,
}

impl NativeLevelsHandle {
    fn new() -> Self {
        Self {
            levels: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<PlayerId, PermissionLevel>> {
        self.levels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn get(&self, player: PlayerId) -> Option<PermissionLevel> {
        self.lock().get(&player).copied()
    }
}

#[derive(Clone)]
pub struct BridgePermissionProvider {
    overrides: MapPermissionProvider,
    native_levels: NativeLevelsHandle,
    op_threshold: PermissionLevel,
    delegate: Option<Arc<dyn PermissionProvider + Send + Sync>>,
}

impl fmt::Debug for BridgePermissionProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BridgePermissionProvider")
            .field("op_threshold", &self.op_threshold)
            .field("has_delegate", &self.delegate.is_some())
            .finish_non_exhaustive()
    }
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
            native_levels: NativeLevelsHandle::new(),
            op_threshold: PermissionLevel::Gamemasters,
            delegate: None,
        }
    }

    pub fn set_delegate(&mut self, delegate: Arc<dyn PermissionProvider + Send + Sync>) {
        self.delegate = Some(delegate);
    }

    pub fn clear_delegate(&mut self) {
        self.delegate = None;
    }

    pub fn has_delegate(&self) -> bool {
        self.delegate.is_some()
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
        self.native_levels.lock().insert(player, level);
    }

    pub fn clear_native_op_level(&mut self, player: PlayerId) {
        self.native_levels.lock().remove(&player);
    }

    pub fn native_op_level(&self, player: PlayerId) -> Option<PermissionLevel> {
        self.native_levels.get(player)
    }

    pub(crate) fn native_levels_handle(&self) -> NativeLevelsHandle {
        self.native_levels.clone()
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
            _ => {
                if let Some(delegate) = &self.delegate {
                    let state = delegate.check_permission(player, node);
                    if state != Tristate::Undefined {
                        return state;
                    }
                }
                if self.is_op(player) {
                    Tristate::True
                } else {
                    Tristate::Undefined
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(raw: u128) -> PlayerId {
        PlayerId::new(raw)
    }

    #[test]
    fn non_op_unknown_node_is_undefined() {
        let provider = BridgePermissionProvider::new();
        assert_eq!(
            provider.check_permission(player(1), "essentials.home"),
            Tristate::Undefined
        );
    }

    #[test]
    fn explicit_grant_is_true() {
        let mut provider = BridgePermissionProvider::new();
        let target = player(1);
        provider.set_permission(target, "essentials.home", true);
        assert_eq!(
            provider.check_permission(target, "essentials.home"),
            Tristate::True
        );
    }

    #[test]
    fn explicit_deny_is_false() {
        let mut provider = BridgePermissionProvider::new();
        let target = player(1);
        provider.set_permission(target, "essentials.home", false);
        assert_eq!(
            provider.check_permission(target, "essentials.home"),
            Tristate::False
        );
    }

    #[test]
    fn op_fallback_unknown_node_is_true() {
        let mut provider = BridgePermissionProvider::new();
        let target = player(1);
        provider.sync_native_op_level(target, PermissionLevel::Gamemasters);
        assert_eq!(
            provider.check_permission(target, "sunrise.perms.admin"),
            Tristate::True
        );
    }

    #[test]
    fn explicit_deny_overrides_op_fallback() {
        let mut provider = BridgePermissionProvider::new();
        let target = player(1);
        provider.sync_native_op_level(target, PermissionLevel::Owners);
        provider.set_permission(target, "sunrise.perms.admin", false);
        assert_eq!(
            provider.check_permission(target, "sunrise.perms.admin"),
            Tristate::False
        );
    }

    struct FixedDelegate(PlayerId, &'static str, Tristate);

    impl PermissionProvider for FixedDelegate {
        fn check_permission(&self, player: PlayerId, node: &str) -> Tristate {
            if player == self.0 && node == self.1 {
                self.2
            } else {
                Tristate::Undefined
            }
        }
    }

    #[test]
    fn delegate_decides_when_overrides_are_undefined() {
        let mut provider = BridgePermissionProvider::new();
        let target = player(1);
        provider.set_delegate(Arc::new(FixedDelegate(
            target,
            "essentials.home",
            Tristate::True,
        )));
        assert_eq!(
            provider.check_permission(target, "essentials.home"),
            Tristate::True
        );
        assert_eq!(
            provider.check_permission(target, "essentials.warp"),
            Tristate::Undefined
        );
    }

    #[test]
    fn explicit_override_beats_delegate() {
        let mut provider = BridgePermissionProvider::new();
        let target = player(1);
        provider.set_delegate(Arc::new(FixedDelegate(
            target,
            "essentials.home",
            Tristate::True,
        )));
        provider.set_permission(target, "essentials.home", false);
        assert_eq!(
            provider.check_permission(target, "essentials.home"),
            Tristate::False
        );
    }

    #[test]
    fn delegate_undefined_falls_through_to_op_fallback() {
        let mut provider = BridgePermissionProvider::new();
        let target = player(1);
        provider.sync_native_op_level(target, PermissionLevel::Gamemasters);
        provider.set_delegate(Arc::new(FixedDelegate(
            target,
            "essentials.home",
            Tristate::Undefined,
        )));
        assert_eq!(
            provider.check_permission(target, "essentials.warp"),
            Tristate::True
        );
        provider.clear_delegate();
        assert_eq!(
            provider.check_permission(target, "essentials.home"),
            Tristate::True
        );
    }
}
