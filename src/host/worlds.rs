//! World lookup and border seams for the bridge host.

use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU8, Ordering};

use mod_api::{
    BlockSide, HostTransaction, Identifier, ItemResource, ItemStack as ModItemStack, ServerHost,
};
use sunrise_plugin_sdk::environment::WorldBorder;
use sunrise_plugin_sdk::identity::WorldId;
use sunrise_plugin_sdk::inventory::{Inventory, InventoryKind};
use sunrise_plugin_sdk::item::{ItemStack, MaterialId};
use sunrise_plugin_sdk::server::TickPhase;
use sunrise_plugin_sdk::spatial::BlockPos;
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
    let mut view = ContainerWorldView { host, level };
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

struct ContainerWorldView<'a> {
    host: &'a mut dyn ServerHost,
    level: mod_api::LevelRef,
}

impl ContainerWorld for ContainerWorldView<'_> {
    fn with_container(&mut self, pos: BlockPos, f: &mut dyn FnMut(&mut Inventory)) -> bool {
        let at = BlockSide {
            level: self.level,
            pos: [pos.x, pos.y, pos.z],
            side: None,
        };
        let Some(size) =
            mod_api::backend_of(&*self.host).and_then(|backend| backend.container_size(at))
        else {
            return false;
        };
        let mut inventory = Inventory::new(inventory_kind_for_size(size));
        let slot_count = size.min(inventory.size());
        if let Some(backend) = mod_api::backend_of(&*self.host) {
            for slot in 0..slot_count {
                let mut loaded = None;
                backend.lend_container_stack(at, slot, &mut |view| {
                    let Some(name) = backend.item_key_id(view.item()) else {
                        return;
                    };
                    let Ok(material) = MaterialId::parse(name) else {
                        return;
                    };
                    let amount = view.count().min(u32::from(u8::MAX)) as u8;
                    let Ok(stack) = ItemStack::new(material, amount) else {
                        return;
                    };
                    loaded = Some(if view.damage() > 0 {
                        stack.with_damage(view.damage())
                    } else {
                        stack
                    });
                });
                let _ = inventory.set(slot, loaded);
            }
        }

        let before = inventory.get_contents();
        f(&mut inventory);
        let after = inventory.get_contents();
        if before == after {
            return true;
        }

        let mut changed = Vec::with_capacity(slot_count);
        let mut native_new = Vec::with_capacity(slot_count);
        for slot in 0..slot_count {
            let is_changed = before[slot] != after[slot];
            changed.push(is_changed);
            let native = if is_changed {
                after[slot].as_ref().and_then(|stack| {
                    let identifier = Identifier::parse(&stack.material.to_string()).ok()?;
                    let key = self.host.item_key(&identifier)?;
                    ModItemStack::new(key, u32::from(stack.amount))
                })
            } else {
                None
            };
            native_new.push(native);
        }

        let _ = self.host.transaction::<(), ()>(|host, tx| {
            let Some(backend) = mod_api::backend_mut_of(host) else {
                return Ok(());
            };
            for slot in 0..slot_count {
                if !changed[slot] {
                    continue;
                }
                if let Some(old) = &before[slot] {
                    let _ = backend.container_extract(at, slot, u32::from(old.amount), tx);
                }
                if let Some(stack) = &native_new[slot] {
                    let resource = ItemResource::of(stack);
                    let _ = backend.container_insert(at, slot, &resource, stack.count(), tx);
                }
            }
            Ok(())
        });
        true
    }
}

fn inventory_kind_for_size(size: usize) -> InventoryKind {
    match size {
        1 => InventoryKind::Beacon,
        2 => InventoryKind::Enchanting,
        3 => InventoryKind::Furnace,
        4 => InventoryKind::Loom,
        5 => InventoryKind::Hopper,
        9 => InventoryKind::Dispenser,
        27 => InventoryKind::ShulkerBox,
        _ => InventoryKind::Chest(size.div_ceil(9).clamp(1, 6) as u8),
    }
}
