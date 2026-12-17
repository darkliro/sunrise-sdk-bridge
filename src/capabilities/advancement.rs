//! Bridge host adapter for advancement progress, awards, and revocation.

use sunrise_plugin_sdk::advancement::{
    AdvancementEngine, AdvancementHandle, AdvancementHost, AdvancementOwner, AdvancementRequest,
    CustomAdvancement,
};
use sunrise_plugin_sdk::capabilities::HostTeardownToken;
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::pdc::NamespacedKey;
use sunrise_plugin_sdk::progression::AdvancementProgress;

#[derive(Default)]
pub struct BridgeAdvancementHost {
    engine: AdvancementEngine,
}

impl BridgeAdvancementHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_quotas(plugin_quota: usize, global_quota: usize) -> Self {
        Self {
            engine: AdvancementEngine::with_quotas(plugin_quota, global_quota),
        }
    }

    pub fn engine(&self) -> &AdvancementEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut AdvancementEngine {
        &mut self.engine
    }

    pub fn awarded_count(&self, owner: &AdvancementOwner) -> usize {
        self.engine.awarded_count(owner)
    }

    pub fn custom_advancement(&self, key: &NamespacedKey) -> Option<&CustomAdvancement> {
        self.engine.custom_advancement(key)
    }

    /// Removes every award, registration, and progress entry owned by `plugin` and revokes its
    /// generation.
    #[allow(deprecated)]
    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        self.engine.cleanup_plugin_direct(plugin)
    }
}

impl AdvancementHost for BridgeAdvancementHost {
    fn award_advancement(
        &mut self,
        owner: &AdvancementOwner,
        request: AdvancementRequest,
    ) -> SdkResult<AdvancementHandle> {
        self.engine.award_advancement(owner, request)
    }

    fn revoke_advancement(
        &mut self,
        owner: &AdvancementOwner,
        handle: AdvancementHandle,
    ) -> SdkResult<bool> {
        self.engine.revoke_advancement(owner, handle)
    }

    fn advancement_progress(
        &self,
        owner: &AdvancementOwner,
        player: PlayerId,
        advancement: &NamespacedKey,
    ) -> Option<AdvancementProgress> {
        self.engine.advancement_progress(owner, player, advancement)
    }

    fn advancement_count(&self, owner: &AdvancementOwner) -> usize {
        self.engine.advancement_count(owner)
    }

    fn register_advancement(
        &mut self,
        _owner: &AdvancementOwner,
        _advancement: NamespacedKey,
        _criteria: &[&str],
    ) -> SdkResult<()> {
        Err(SdkError::Unsupported(
            "custom advancement registration is not supported by this host".to_owned(),
        ))
    }

    fn grant_criterion(
        &mut self,
        _owner: &AdvancementOwner,
        _player: PlayerId,
        _advancement: &NamespacedKey,
        _criterion: &str,
    ) -> SdkResult<bool> {
        Err(SdkError::Unsupported(
            "advancement criteria are not supported by this host".to_owned(),
        ))
    }

    fn revoke_criterion(
        &mut self,
        _owner: &AdvancementOwner,
        _player: PlayerId,
        _advancement: &NamespacedKey,
        _criterion: &str,
    ) -> SdkResult<bool> {
        Err(SdkError::Unsupported(
            "advancement criteria are not supported by this host".to_owned(),
        ))
    }

    fn cleanup_plugin(&mut self, _token: &HostTeardownToken, plugin: &str) -> usize {
        BridgeAdvancementHost::cleanup_plugin(self, plugin)
    }
}
