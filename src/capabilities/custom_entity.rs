//! Bridge host adapter for bounded NBT custom entities.

use sunrise_plugin_sdk::capabilities::HostTeardownToken;
use sunrise_plugin_sdk::custom_entity::{
    CustomEntityEngine, CustomEntityHandle, CustomEntityHost, CustomEntityOwner,
};
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::identity::WorldId;
use sunrise_plugin_sdk::nbt::NbtCompound;
use sunrise_plugin_sdk::spatial::Location;

#[derive(Clone, Default)]
pub struct BridgeCustomEntityHost {
    engine: CustomEntityEngine,
}

impl BridgeCustomEntityHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(max_per_plugin: usize, max_global: usize) -> Self {
        Self {
            engine: CustomEntityEngine::with_limits(max_per_plugin, max_global),
        }
    }

    pub fn engine(&self) -> &CustomEntityEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut CustomEntityEngine {
        &mut self.engine
    }

    pub fn entity_nbt(&self, handle: CustomEntityHandle) -> Option<&NbtCompound> {
        self.engine.entity_nbt(handle)
    }

    pub fn entity_world_location(
        &self,
        handle: CustomEntityHandle,
    ) -> Option<(&WorldId, &Location)> {
        self.engine.entity_world_location(handle)
    }

    pub fn update_nbt_entity(
        &mut self,
        _owner: &CustomEntityOwner,
        _handle: CustomEntityHandle,
        _nbt: &NbtCompound,
    ) -> SdkResult<()> {
        Err(SdkError::Unsupported(
            "bounded NBT custom entity updates are not supported by this host".to_owned(),
        ))
    }

    pub fn cleanup_chunk_direct(&mut self, world: WorldId, chunk: (i32, i32)) -> usize {
        self.engine.cleanup_chunk_direct(world, chunk)
    }

    /// Removes every entity owned by `plugin` and revokes its generation.
    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        self.engine.cleanup_plugin_direct(plugin)
    }
}

impl CustomEntityHost for BridgeCustomEntityHost {
    fn spawn_nbt_entity(
        &mut self,
        _owner: &CustomEntityOwner,
        _world: &WorldId,
        _location: &Location,
        _nbt: &NbtCompound,
    ) -> SdkResult<CustomEntityHandle> {
        Err(SdkError::Unsupported(
            "bounded NBT custom entity spawning is not supported by this host".to_owned(),
        ))
    }

    fn remove_nbt_entity(
        &mut self,
        _owner: &CustomEntityOwner,
        _handle: CustomEntityHandle,
    ) -> SdkResult<()> {
        Err(SdkError::Unsupported(
            "bounded NBT custom entity removal is not supported by this host".to_owned(),
        ))
    }

    fn custom_entity_count(&self, owner: &CustomEntityOwner) -> usize {
        self.engine.custom_entity_count(owner)
    }

    fn cleanup_plugin(&mut self, _token: &HostTeardownToken, plugin: &str) -> usize {
        BridgeCustomEntityHost::cleanup_plugin(self, plugin)
    }
}
