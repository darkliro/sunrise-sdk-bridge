//! Bridge host adapter for loot table registry and generation.

use sunrise_plugin_sdk::capabilities::HostTeardownToken;
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::item::ItemStack;
use sunrise_plugin_sdk::loot::{
    LootEngine, LootHandle, LootHost, LootOwner, LootRequest, LootTable,
};
use sunrise_plugin_sdk::pdc::NamespacedKey;

#[derive(Default)]
pub struct BridgeLootHost {
    engine: LootEngine,
}

impl BridgeLootHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(max_per_plugin: usize, max_global: usize) -> Self {
        Self {
            engine: LootEngine::with_limits(max_per_plugin, max_global),
        }
    }

    pub fn engine(&self) -> &LootEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut LootEngine {
        &mut self.engine
    }

    pub fn request_for(&self, handle: LootHandle) -> Option<&LootRequest> {
        self.engine.request_for(handle)
    }

    pub fn register_table(
        &mut self,
        owner: &LootOwner,
        key: NamespacedKey,
        table: LootTable,
    ) -> SdkResult<()> {
        self.engine.register_table(owner, key, table)
    }

    pub fn unregister_table(&mut self, owner: &LootOwner, key: &NamespacedKey) -> SdkResult<bool> {
        self.engine.unregister_table(owner, key)
    }

    pub fn loot_table(&self, key: &NamespacedKey) -> Option<&LootTable> {
        self.engine.loot_table(key)
    }

    pub fn registered_table(&self, key: &NamespacedKey) -> Option<&LootTable> {
        self.engine.registered_table(key)
    }

    /// Removes every loot table and pending loot request owned by `plugin` and revokes its
    /// generation.
    #[allow(deprecated)]
    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        self.engine.cleanup_plugin_direct(plugin)
    }
}

impl LootHost for BridgeLootHost {
    fn generate_loot(&mut self, owner: &LootOwner, request: LootRequest) -> SdkResult<LootHandle> {
        self.engine.generate_loot(owner, request)
    }

    fn take_loot(&mut self, owner: &LootOwner, handle: LootHandle) -> SdkResult<Vec<ItemStack>> {
        self.engine.take_loot(owner, handle)
    }

    fn pending_loot_count(&self, owner: &LootOwner) -> usize {
        self.engine.pending_loot_count(owner)
    }

    fn cleanup_plugin(&mut self, _token: &HostTeardownToken, plugin: &str) -> usize {
        BridgeLootHost::cleanup_plugin(self, plugin)
    }

    fn register_table(
        &mut self,
        owner: &LootOwner,
        key: NamespacedKey,
        table: LootTable,
    ) -> SdkResult<()> {
        self.engine.register_table(owner, key, table)
    }

    fn unregister_table(&mut self, owner: &LootOwner, key: &NamespacedKey) -> SdkResult<bool> {
        self.engine.unregister_table(owner, key)
    }

    fn loot_table(&self, key: &NamespacedKey) -> Option<&LootTable> {
        self.engine.loot_table(key)
    }
}
