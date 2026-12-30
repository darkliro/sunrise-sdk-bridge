//! Bridge host adapter for owner-bound TextDisplay holograms.

use std::collections::{BTreeMap, BTreeSet};

use mod_api::ServerHost;
use sunrise_plugin_sdk::capabilities::HostTeardownToken;
use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::display::PacketBudget;
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::hologram::{
    Billboard, HologramEngine, HologramHost, HologramOwner, HologramPacket, TextDisplayHandle,
    TextDisplaySnapshot,
};
use sunrise_plugin_sdk::identity::{PlayerId, WorldId};
use sunrise_plugin_sdk::spatial::{ChunkPos, Location};

pub struct BridgeHologramHost {
    engine: HologramEngine,
    owners: BTreeMap<TextDisplayHandle, HologramOwner>,
    spawned: BTreeMap<TextDisplayHandle, mod_api::EntityRef>,
    visibility: BTreeMap<(TextDisplayHandle, PlayerId), bool>,
    pending_native_removals: Vec<mod_api::EntityRef>,
}

impl Default for BridgeHologramHost {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeHologramHost {
    pub fn new() -> Self {
        Self {
            engine: HologramEngine::new(),
            owners: BTreeMap::new(),
            spawned: BTreeMap::new(),
            visibility: BTreeMap::new(),
            pending_native_removals: Vec::new(),
        }
    }

    pub fn with_budget(budget: PacketBudget) -> Self {
        Self {
            engine: HologramEngine::with_budget(budget),
            owners: BTreeMap::new(),
            spawned: BTreeMap::new(),
            visibility: BTreeMap::new(),
            pending_native_removals: Vec::new(),
        }
    }

    pub fn engine(&self) -> &HologramEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut HologramEngine {
        &mut self.engine
    }

    pub fn packets(&self) -> &[HologramPacket] {
        self.engine.packets()
    }

    pub fn take_packets(&mut self) -> Vec<HologramPacket> {
        self.engine.take_packets()
    }

    pub fn tick(&mut self) {
        self.engine.tick();
    }

    pub fn advance_ticks(&mut self, ticks: u32) {
        self.engine.advance_ticks(ticks);
    }

    /// Removes every hologram owned by `plugin` and revokes its generation.
    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        let mut handles: BTreeSet<TextDisplayHandle> = self
            .owners
            .iter()
            .filter(|(_, owner)| owner.plugin_name() == plugin)
            .map(|(handle, _)| *handle)
            .collect();
        for handle in self.spawned.keys().copied() {
            if self.engine.text_display_owner(handle) == Some(plugin) {
                handles.insert(handle);
            }
        }
        let removed = self.engine.cleanup_plugin_direct(plugin);
        for handle in handles {
            self.owners.remove(&handle);
            self.visibility
                .retain(|(visible_handle, _), _| *visible_handle != handle);
            if let Some(entity) = self.spawned.remove(&handle) {
                self.pending_native_removals.push(entity);
            }
        }
        removed
    }

    pub fn set_player_visibility(
        &mut self,
        handle: TextDisplayHandle,
        player: PlayerId,
        visible: bool,
    ) -> SdkResult<()> {
        if let Some(owner) = self.owners.get(&handle).cloned() {
            self.engine
                .update_player_visibility(&owner, handle, player, visible)?;
        } else if self.engine.text_display(handle).is_none() {
            return Err(SdkError::InvalidArgument(format!(
                "unknown text display handle {}",
                handle.0
            )));
        }
        self.visibility.insert((handle, player), visible);
        Ok(())
    }

    fn apply_player_visibility(
        &mut self,
        handle: TextDisplayHandle,
        player: PlayerId,
        visible: bool,
    ) -> SdkResult<()> {
        if self.engine.text_display(handle).is_none() {
            return Err(SdkError::InvalidArgument(format!(
                "unknown text display handle {}",
                handle.0
            )));
        }
        self.visibility.insert((handle, player), visible);
        Ok(())
    }

    pub fn player_visibility(&self, handle: TextDisplayHandle, player: PlayerId) -> Option<bool> {
        self.visibility
            .get(&(handle, player))
            .copied()
            .or_else(|| self.engine.player_visibility(handle, player))
    }

    pub fn visibility_overrides(&self) -> &BTreeMap<(TextDisplayHandle, PlayerId), bool> {
        &self.visibility
    }

    pub fn cleanup_player(&mut self, player: PlayerId) -> usize {
        self.visibility
            .retain(|(_, visible_player), _| *visible_player != player);
        self.engine.cleanup_player_direct(player)
    }

    pub fn cleanup_chunk(&mut self, world: &WorldId, chunk: ChunkPos) -> usize {
        let mut candidates = BTreeSet::new();
        candidates.extend(self.owners.keys().copied());
        candidates.extend(self.spawned.keys().copied());
        candidates.extend(self.visibility.keys().map(|(handle, _)| *handle));
        let handles: Vec<TextDisplayHandle> = candidates
            .into_iter()
            .filter(|handle| {
                self.engine.text_display(*handle).is_some_and(|snapshot| {
                    &snapshot.world == world && snapshot.location.chunk_pos() == chunk
                })
            })
            .collect();
        for handle in handles {
            self.owners.remove(&handle);
            self.visibility
                .retain(|(visible_handle, _), _| *visible_handle != handle);
        }
        self.engine.cleanup_chunk_direct(world, chunk)
    }

    /// Dispatches ready hologram packets to the native server.
    pub fn flush_to(&mut self, host: &mut dyn ServerHost) -> usize {
        for entity in self.pending_native_removals.drain(..) {
            let _ = entity.remove(&mut *host, mod_api::RemovalReason::Discarded);
        }
        self.engine.flush();
        let packets = self.engine.take_packets();
        let mut applied = 0;
        for packet in packets {
            match packet {
                HologramPacket::SpawnTextDisplay { handle, .. } => {
                    if self.spawned.contains_key(&handle) {
                        continue;
                    }
                    if let Some(snapshot) = self.engine.text_display(handle)
                        && let Some(entity) = spawn_native(host, &snapshot)
                    {
                        self.spawned.insert(handle, entity);
                        applied += 1;
                    }
                }
                HologramPacket::UpdateTextDisplay {
                    handle,
                    lines,
                    billboard,
                    background,
                    line_width,
                    ..
                } => {
                    let Some(&entity) = self.spawned.get(&handle) else {
                        continue;
                    };
                    apply_native(host, entity, &lines, line_width, background, billboard);
                    applied += 1;
                }
                HologramPacket::RemoveTextDisplay { handle } => {
                    self.owners.remove(&handle);
                    self.visibility
                        .retain(|(visible_handle, _), _| *visible_handle != handle);
                    if let Some(entity) = self.spawned.remove(&handle) {
                        let _ = entity.remove(&mut *host, mod_api::RemovalReason::Discarded);
                        applied += 1;
                    }
                }
                HologramPacket::SetPlayerVisibility {
                    handle,
                    player,
                    visible,
                } if self
                    .apply_player_visibility(handle, player, visible)
                    .is_ok() =>
                {
                    applied += 1;
                }
                _ => {}
            }
        }
        applied
    }

    pub fn apply_to(&mut self, host: &mut dyn ServerHost) -> usize {
        self.flush_to(host)
    }
}

fn native_billboard(billboard: Billboard) -> mod_api::Billboard {
    match billboard {
        Billboard::Fixed => mod_api::Billboard::Fixed,
        Billboard::Vertical => mod_api::Billboard::Vertical,
        Billboard::Horizontal => mod_api::Billboard::Horizontal,
        Billboard::Center => mod_api::Billboard::Center,
    }
}

fn native_lines(lines: &[Component]) -> mod_api::Text {
    let joined = lines
        .iter()
        .map(Component::to_plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    mod_api::Text::literal(joined)
}

fn spawn_native(
    host: &mut dyn ServerHost,
    snapshot: &TextDisplaySnapshot,
) -> Option<mod_api::EntityRef> {
    let level = crate::host::worlds::level_for_world(&*host, &snapshot.world)?;
    let at = [
        snapshot.location.x,
        snapshot.location.y,
        snapshot.location.z,
    ];
    let spawn = mod_api::EntitySpawn::new(mod_api::SpawnBody::General);
    let entity = level.spawn_entity(&mut *host, "minecraft:text_display", at, &spawn)?;
    apply_native(
        host,
        entity,
        &snapshot.lines,
        snapshot.line_width,
        snapshot.background,
        snapshot.billboard,
    );
    Some(entity)
}

fn apply_native(
    host: &mut dyn ServerHost,
    entity: mod_api::EntityRef,
    lines: &[Component],
    line_width: i32,
    background: Option<u32>,
    billboard: Billboard,
) {
    let Some(display) = host.display(entity) else {
        return;
    };
    let _ = display.set_text(&mut *host, native_lines(lines));
    let _ = display.set_line_width(&mut *host, line_width);
    if let Some(color) = background {
        let _ = display.set_background(&mut *host, color as i32);
    }
    let _ = display.set_billboard(&mut *host, native_billboard(billboard));
}

impl HologramHost for BridgeHologramHost {
    fn packet_budget(&self) -> &PacketBudget {
        self.engine.budget()
    }

    fn spawn_text_display(
        &mut self,
        owner: &HologramOwner,
        world: &WorldId,
        location: &Location,
        lines: &[Component],
    ) -> SdkResult<TextDisplayHandle> {
        let handle = <HologramEngine as HologramHost>::spawn_text_display(
            &mut self.engine,
            owner,
            world,
            location,
            lines,
        )?;
        self.owners.insert(handle, owner.clone());
        Ok(handle)
    }

    fn update_text_display(
        &mut self,
        owner: &HologramOwner,
        handle: TextDisplayHandle,
        lines: &[Component],
    ) -> SdkResult<()> {
        <HologramEngine as HologramHost>::update_text_display(
            &mut self.engine,
            owner,
            handle,
            lines,
        )
    }

    fn remove_text_display(
        &mut self,
        owner: &HologramOwner,
        handle: TextDisplayHandle,
    ) -> SdkResult<()> {
        let result =
            <HologramEngine as HologramHost>::remove_text_display(&mut self.engine, owner, handle);
        if result.is_ok() {
            self.owners.remove(&handle);
            self.visibility
                .retain(|(visible_handle, _), _| *visible_handle != handle);
        }
        result
    }

    fn cleanup_plugin(&mut self, _token: &HostTeardownToken, plugin: &str) -> usize {
        BridgeHologramHost::cleanup_plugin(self, plugin)
    }

    fn cleanup_player(&mut self, _token: &HostTeardownToken, player: PlayerId) -> usize {
        BridgeHologramHost::cleanup_player(self, player)
    }

    fn cleanup_chunk(
        &mut self,
        _token: &HostTeardownToken,
        world: &WorldId,
        chunk: ChunkPos,
    ) -> usize {
        BridgeHologramHost::cleanup_chunk(self, world, chunk)
    }
}
