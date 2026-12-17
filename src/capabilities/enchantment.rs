//! Bridge host adapter for enchantment registries and application.

use sunrise_plugin_sdk::capabilities::HostTeardownToken;
use sunrise_plugin_sdk::enchantment::{
    CustomEnchantmentSpec, EnchantmentEngine, EnchantmentHandle, EnchantmentHost, EnchantmentOwner,
    EnchantmentRequest,
};
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::item::ItemStack;
use sunrise_plugin_sdk::pdc::NamespacedKey;

#[derive(Default)]
pub struct BridgeEnchantmentHost {
    engine: EnchantmentEngine,
}

impl BridgeEnchantmentHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(max_per_plugin: usize, max_global: usize) -> Self {
        Self {
            engine: EnchantmentEngine::with_limits(max_per_plugin, max_global),
        }
    }

    pub fn with_quota_limits(
        max_per_plugin: usize,
        max_global: usize,
        max_custom_per_plugin: usize,
        max_custom_global: usize,
    ) -> Self {
        Self {
            engine: EnchantmentEngine::with_quota_limits(
                max_per_plugin,
                max_global,
                max_custom_per_plugin,
                max_custom_global,
            ),
        }
    }

    pub fn engine(&self) -> &EnchantmentEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut EnchantmentEngine {
        &mut self.engine
    }

    pub fn register_custom_enchantment(
        &mut self,
        owner: &EnchantmentOwner,
        spec: CustomEnchantmentSpec,
    ) -> SdkResult<()> {
        self.engine.register_custom_enchantment(owner, spec)
    }

    pub fn unregister_custom_enchantment(
        &mut self,
        owner: &EnchantmentOwner,
        key: &NamespacedKey,
    ) -> SdkResult<bool> {
        self.engine.unregister_custom_enchantment(owner, key)
    }

    pub fn custom_enchantment(&self, key: &NamespacedKey) -> Option<&CustomEnchantmentSpec> {
        self.engine.custom_enchantment(key)
    }

    pub fn custom_enchantment_count(&self, owner: &EnchantmentOwner) -> usize {
        self.engine.custom_enchantment_count(owner)
    }

    /// Removes every enchantment application and custom definition owned by `plugin` and revokes
    /// its generation.
    #[allow(deprecated)]
    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        self.engine.cleanup_plugin_direct(plugin)
    }
}

impl EnchantmentHost for BridgeEnchantmentHost {
    fn apply_enchantment(
        &mut self,
        owner: &EnchantmentOwner,
        request: EnchantmentRequest,
    ) -> SdkResult<EnchantmentHandle> {
        self.engine.apply_enchantment(owner, request)
    }

    fn remove_enchantment(
        &mut self,
        owner: &EnchantmentOwner,
        handle: EnchantmentHandle,
    ) -> SdkResult<bool> {
        self.engine.remove_enchantment(owner, handle)
    }

    fn enchanted_item(
        &self,
        owner: &EnchantmentOwner,
        handle: EnchantmentHandle,
    ) -> Option<ItemStack> {
        self.engine.enchanted_item(owner, handle)
    }

    fn enchantment_count(&self, owner: &EnchantmentOwner) -> usize {
        self.engine.enchantment_count(owner)
    }

    fn cleanup_plugin(&mut self, _token: &HostTeardownToken, plugin: &str) -> usize {
        BridgeEnchantmentHost::cleanup_plugin(self, plugin)
    }
}
