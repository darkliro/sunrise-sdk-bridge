//! Bridge host adapter for owner-bound TextDisplay holograms.

use std::collections::BTreeMap;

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
    spawned: BTreeMap<TextDisplayHandle, mod_api::EntityRef>,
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
            spawned: BTreeMap::new(),
            pending_native_removals: Vec::new(),
        }
    }

    pub fn with_budget(budget: PacketBudget) -> Self {
        Self {
            engine: HologramEngine::with_budget(budget),
            spawned: BTreeMap::new(),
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
        let handles: Vec<TextDisplayHandle> = self
            .spawned
            .keys()
            .copied()
            .filter(|handle| self.engine.text_display_owner(*handle) == Some(plugin))
            .collect();
        let removed = self.engine.cleanup_plugin_direct(plugin);
        for handle in handles {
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
        let _ = (handle, player, visible);
        Err(SdkError::Unsupported(
            "per-player hologram visibility is not supported by this host".to_owned(),
        ))
    }

    pub fn cleanup_player(&mut self, player: PlayerId) -> usize {
        self.engine.cleanup_player_direct(player)
    }

    pub fn cleanup_chunk(&mut self, world: &WorldId, chunk: ChunkPos) -> usize {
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
                    if let Some(entity) = self.spawned.remove(&handle) {
                        let _ = entity.remove(&mut *host, mod_api::RemovalReason::Discarded);
                        applied += 1;
                    }
                }
                HologramPacket::SetPlayerVisibility {
                    handle,
                    player,
                    visible,
                } => {
                    let _ = self.set_player_visibility(handle, player, visible);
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
        <HologramEngine as HologramHost>::spawn_text_display(
            &mut self.engine,
            owner,
            world,
            location,
            lines,
        )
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
        <HologramEngine as HologramHost>::remove_text_display(&mut self.engine, owner, handle)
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
