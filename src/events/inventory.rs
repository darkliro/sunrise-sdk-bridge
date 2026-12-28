//! Inventory, menu, crafting, enchanting, anvil, furnace, drop, and interaction hooks.

use std::panic::{AssertUnwindSafe, catch_unwind};

use mod_api::Host;
use sunrise_plugin_sdk::block_data::BlockFace;
use sunrise_plugin_sdk::entity::{EntityId, EquipmentSlot};
use sunrise_plugin_sdk::event::{Cancellable, dispatch_event, dispatch_event_observe};
use sunrise_plugin_sdk::events::inventory::{
    CraftItemEvent, FurnaceSmeltEvent, InventoryClickEvent, InventoryCloseEvent,
    InventoryMoveItemEvent, InventoryOpenEvent, PrepareAnvilEvent, PrepareItemCraftEvent,
};
use sunrise_plugin_sdk::events::misc::{
    EnchantItemEvent, EnchantmentOffer, PrepareItemEnchantEvent,
};
use sunrise_plugin_sdk::events::player::{
    EventResult, InteractAction, PlayerDropItemEvent, PlayerInteractEntityEvent,
    PlayerInteractEvent,
};
use sunrise_plugin_sdk::identity::{InventoryId, PlayerId, WorldId};
use sunrise_plugin_sdk::inventory::{
    ClickType, InventoryAction, InventoryHolder, InventoryKind, InventorySection,
};
use sunrise_plugin_sdk::item::{ItemStack, MaterialId};
use sunrise_plugin_sdk::pdc::NamespacedKey;
use sunrise_plugin_sdk::spatial::BlockPos;

use crate::host::worlds::world_id_for;
use crate::runtime::ActiveBridgeContext;

fn dispatch_observe<E: 'static>(ctx: &mut ActiveBridgeContext<'_>, event: &mut E) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event_observe(ctx, event);
    }));
}

fn dispatch_cancellable<E: Cancellable + 'static>(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut E,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event(ctx, event);
    }));
}

fn empty_item_stack() -> ItemStack {
    ItemStack::new(MaterialId::AIR, 0).expect("empty item stack is valid")
}

fn sdk_item_from_mod(host: &dyn Host, stack: &mod_api::ItemStack) -> Option<ItemStack> {
    let name = {
        let backend = mod_api::backend_of(host)?;
        backend.item_key_id(stack.item())?.to_owned()
    };
    let material = MaterialId::parse(&name).ok()?;
    let amount = stack.count().clamp(1, u32::from(u8::MAX)) as u8;
    let mut out = ItemStack::new(material, amount).ok()?;
    let damage = stack.damage();
    if damage > 0 {
        out = out.with_damage(damage);
    }
    Some(out)
}

fn mod_item_from_sdk(host: &dyn Host, stack: &ItemStack) -> Option<mod_api::ItemStack> {
    let identifier = mod_api::Identifier::parse(&stack.material.to_string()).ok()?;
    let key = host.item_key(&identifier)?;
    let mut out = mod_api::ItemStack::new(key, u32::from(stack.amount))?;
    if let Some(damage) = stack.components.damage {
        out.set_damage(damage);
    }
    Some(out)
}

fn sdk_item_from_id(id: &str) -> Option<ItemStack> {
    let material = MaterialId::parse(id).ok()?;
    ItemStack::new(material, 1).ok()
}

fn parse_key(raw: &str) -> NamespacedKey {
    NamespacedKey::parse(raw).unwrap_or_else(|_| NamespacedKey::minecraft_static("unknown"))
}

fn inventory_kind_from_menu(menu: &str) -> InventoryKind {
    match menu.strip_prefix("minecraft:").unwrap_or(menu) {
        "generic_9x1" => InventoryKind::Chest(1),
        "generic_9x2" => InventoryKind::Chest(2),
        "generic_9x3" => InventoryKind::Chest(3),
        "generic_9x4" => InventoryKind::Chest(4),
        "generic_9x5" => InventoryKind::Chest(5),
        "generic_9x6" => InventoryKind::Chest(6),
        "generic_3x3" => InventoryKind::Dispenser,
        "anvil" => InventoryKind::Anvil,
        "beacon" => InventoryKind::Beacon,
        "blast_furnace" => InventoryKind::BlastFurnace,
        "brewing_stand" => InventoryKind::Brewing,
        "cartography_table" => InventoryKind::Cartography,
        "crafter_3x3" => InventoryKind::Crafter,
        "crafting" => InventoryKind::Workbench,
        "dropper_3x3" => InventoryKind::Dropper,
        "enchantment" => InventoryKind::Enchanting,
        "furnace" => InventoryKind::Furnace,
        "grindstone" => InventoryKind::Grindstone,
        "hopper" => InventoryKind::Hopper,
        "inventory" => InventoryKind::Player,
        "lectern" => InventoryKind::Lectern,
        "loom" => InventoryKind::Loom,
        "merchant" => InventoryKind::Merchant,
        "shulker_box" => InventoryKind::ShulkerBox,
        "smithing" => InventoryKind::Smithing,
        "smoker" => InventoryKind::Smoker,
        "stonecutter" => InventoryKind::Stonecutter,
        _ => InventoryKind::Chest(3),
    }
}

fn container_holder(world: WorldId, pos: Option<[i32; 3]>) -> Option<InventoryHolder> {
    let [x, y, z] = pos?;
    Some(InventoryHolder::Block {
        world,
        pos: BlockPos::new(x, y, z),
    })
}

fn click_type_from_mode(button: i32, mode: i32) -> ClickType {
    match mode {
        1 if button == 1 => ClickType::ShiftRight,
        1 => ClickType::ShiftLeft,
        2 => ClickType::NumberKey,
        3 => ClickType::Creative,
        4 if button == 1 => ClickType::ControlDrop,
        4 => ClickType::Drop,
        6 => ClickType::DoubleClick,
        _ => match button {
            0 => ClickType::Left,
            1 => ClickType::Right,
            2 => ClickType::Middle,
            _ => ClickType::NumberKey,
        },
    }
}

fn action_from_mode(button: i32, mode: i32) -> InventoryAction {
    match mode {
        0 => match button {
            0 => InventoryAction::PickupAll,
            1 => InventoryAction::PickupHalf,
            2 => InventoryAction::CloneStack,
            _ => InventoryAction::Nothing,
        },
        1 => InventoryAction::MoveToOtherInventory,
        2 => InventoryAction::HotbarSwap,
        3 => InventoryAction::CloneStack,
        4 if button == 1 => InventoryAction::DropOneSlot,
        4 => InventoryAction::DropAllSlot,
        5 => InventoryAction::PlaceSome,
        6 => InventoryAction::CollectToCursor,
        _ => InventoryAction::Nothing,
    }
}

fn section_for_slot(kind: InventoryKind, raw_slot: i32) -> Option<InventorySection> {
    if raw_slot < 0 {
        return Some(InventorySection::Outside);
    }
    let top = kind.size() as i32;
    if raw_slot < top {
        Some(InventorySection::Top)
    } else {
        Some(InventorySection::Bottom)
    }
}

fn convert_menu_slot(kind: InventoryKind, raw_slot: i32) -> i32 {
    if raw_slot < 0 {
        return -1;
    }
    let top = kind.size() as i32;
    if raw_slot < top {
        return raw_slot;
    }
    let offset = raw_slot - top;
    if offset < 27 {
        9 + offset
    } else if offset < 36 {
        offset - 27
    } else {
        raw_slot
    }
}

fn tri_state_to_event_result(state: mod_api::TriState) -> EventResult {
    match state {
        mod_api::TriState::False => EventResult::Deny,
        mod_api::TriState::True => EventResult::Allow,
        mod_api::TriState::Default => EventResult::Default,
        _ => EventResult::Default,
    }
}

fn event_result_to_tri_state(result: EventResult) -> mod_api::TriState {
    match result {
        EventResult::Deny => mod_api::TriState::False,
        EventResult::Allow => mod_api::TriState::True,
        EventResult::Default => mod_api::TriState::Default,
        _ => mod_api::TriState::Default,
    }
}

fn equipment_slot_from_hand(hand: mod_api::Hand) -> EquipmentSlot {
    match hand {
        mod_api::Hand::Main => EquipmentSlot::Hand,
        mod_api::Hand::Off => EquipmentSlot::OffHand,
    }
}

fn block_face_from_array(face: [i32; 3]) -> Option<BlockFace> {
    Some(match face {
        [0, 0, -1] => BlockFace::North,
        [1, 0, 0] => BlockFace::East,
        [0, 0, 1] => BlockFace::South,
        [-1, 0, 0] => BlockFace::West,
        [0, 1, 0] => BlockFace::Up,
        [0, -1, 0] => BlockFace::Down,
        _ => return None,
    })
}

fn acting_player_id(ctx: &mut ActiveBridgeContext<'_>) -> PlayerId {
    ctx.host()
        .players()
        .acting_player()
        .map(|player| PlayerId::new(player.uuid()))
        .unwrap_or_default()
}

pub fn on_container_opened(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::ContainerOpenedEvent<'_>,
) {
    let kind = inventory_kind_from_menu(event.kind);
    let mut sdk_event = InventoryOpenEvent {
        player: PlayerId::new(event.player),
        inventory_id: InventoryId::new(0),
        inventory_kind: kind,
        holder: container_holder(world_id_for("minecraft:overworld"), event.pos),
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_player_container_open(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PlayerContainerOpenEvent<'_>,
) {
    let mut sdk_event = InventoryOpenEvent {
        player: PlayerId::new(event.player),
        inventory_id: InventoryId::new(0),
        inventory_kind: inventory_kind_from_menu(event.menu_type),
        holder: container_holder(world_id_for(event.dimension), event.pos),
        cancelled: false,
    };
    dispatch_observe(ctx, &mut sdk_event);
}

pub fn on_player_container_close(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PlayerContainerCloseEvent<'_>,
) {
    let mut sdk_event = InventoryCloseEvent {
        player: PlayerId::new(event.player.uuid()),
        inventory_id: InventoryId::new(0),
        inventory_kind: inventory_kind_from_menu(event.menu_type),
        holder: container_holder(world_id_for("minecraft:overworld"), event.pos),
    };
    dispatch_observe(ctx, &mut sdk_event);
}

pub fn on_menu_clicked(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::MenuClickedEvent<'_>,
) -> bool {
    let player = PlayerId::new(event.uuid);
    let kind = inventory_kind_from_menu(event.menu);
    let holder = if kind == InventoryKind::Player {
        Some(InventoryHolder::Player(player))
    } else {
        None
    };
    let hotbar_button = if event.mode == 2 && (0..=8).contains(&event.button) {
        Some(event.button as u8)
    } else {
        None
    };
    ctx.state.aux.inventory_tx.begin_click_event(player, &[]);
    let mut sdk_event = InventoryClickEvent {
        player,
        inventory_id: InventoryId::new(event.window.max(0) as u64),
        inventory_kind: kind,
        holder,
        title: None,
        clicked_section: section_for_slot(kind, event.slot),
        slot: convert_menu_slot(kind, event.slot),
        raw_slot: event.slot,
        click: click_type_from_mode(event.button, event.mode),
        action: action_from_mode(event.button, event.mode),
        current_item: None,
        cursor: None,
        hotbar_button,
        cancelled: false,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    let suppressed = ctx.state.aux.inventory_tx.end_click_event();
    let _ = ctx.state.aux.inventory_tx.take_click_suppressed();
    sdk_event.cancelled || suppressed
}

pub fn on_inventory_move_item(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::InventoryMoveItemEvent<'_>,
) {
    let Some(item) = sdk_item_from_id(event.item) else {
        return;
    };
    let world = world_id_for("minecraft:overworld");
    let mut sdk_event = InventoryMoveItemEvent {
        world: world.clone(),
        source_kind: InventoryKind::Hopper,
        destination_kind: InventoryKind::Chest(1),
        item,
        source_holder: container_holder(world.clone(), Some(event.source)),
        destination_holder: container_holder(world, Some(event.destination)),
        source_slot: None,
        destination_slot: None,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_prepare_item_craft(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PrepareItemCraftEvent<'_>,
) -> Option<mod_api::ItemStack> {
    let mut sdk_event = PrepareItemCraftEvent {
        player: PlayerId::new(event.player),
        recipe_key: None,
        result: None,
        is_repair: false,
        cancelled: false,
    };
    dispatch_observe(ctx, &mut sdk_event);
    let host = ctx.host();
    let host_ref: &dyn Host = &*host;
    sdk_event
        .result
        .as_ref()
        .and_then(|stack| mod_item_from_sdk(host_ref, stack))
}

pub fn on_item_crafted(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::ItemCraftedEvent<'_>,
) {
    let result = {
        let host = ctx.host();
        let host_ref: &dyn Host = &*host;
        sdk_item_from_mod(host_ref, event.stack)
    };
    let mut sdk_event = CraftItemEvent {
        player: PlayerId::new(event.player),
        recipe_key: parse_key(event.recipe),
        result,
        click: ClickType::Left,
        action: InventoryAction::Nothing,
        cancelled: false,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
}

pub fn on_anvil_update(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::AnvilUpdateEvent<'_>,
) {
    let initial_result = {
        let host = ctx.host();
        let host_ref: &dyn Host = &*host;
        event
            .inputs
            .vanilla_output
            .and_then(|stack| sdk_item_from_mod(host_ref, stack))
    };
    let initial_cost = event.inputs.vanilla_xp_cost.max(0) as u32;
    let mut sdk_event = PrepareAnvilEvent {
        result: initial_result.clone(),
        repair_cost: initial_cost,
    };
    dispatch_observe(ctx, &mut sdk_event);
    if sdk_event.result != initial_result {
        match &sdk_event.result {
            Some(stack) => {
                let host = ctx.host();
                let host_ref: &dyn Host = &*host;
                if let Some(mod_stack) = mod_item_from_sdk(host_ref, stack) {
                    event.edits.output = mod_api::item::menu::StackResult::Set(Some(mod_stack));
                }
            }
            None => {
                event.edits.output = mod_api::item::menu::StackResult::Set(None);
            }
        }
    }
    if sdk_event.repair_cost != initial_cost {
        event.edits.xp_cost = i32::try_from(sdk_event.repair_cost).unwrap_or(i32::MAX);
    }
}

pub fn on_furnace_smelt(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::FurnaceSmeltEvent<'_>,
) {
    let Some(source) = sdk_item_from_id(event.item) else {
        return;
    };
    let Some(result) = sdk_item_from_id(event.result) else {
        return;
    };
    let mut sdk_event = FurnaceSmeltEvent {
        world: world_id_for("minecraft:overworld"),
        block: BlockPos::new(event.pos[0], event.pos[1], event.pos[2]),
        source,
        result,
        cancelled: false,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
}

pub fn on_prepare_item_enchant(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PrepareItemEnchantEvent<'_>,
) {
    let Ok(item) = ItemStack::new(MaterialId::AIR, 1) else {
        return;
    };
    let offers = std::array::from_fn(|index| {
        let cost = (*event.costs)[index];
        (cost > 0).then(|| {
            EnchantmentOffer::new(
                NamespacedKey::minecraft_static("unknown"),
                0,
                u32::try_from(cost).unwrap_or(u32::MAX),
            )
        })
    });
    let mut sdk_event = PrepareItemEnchantEvent::new(
        PlayerId::new(event.player),
        item,
        BlockPos::new(event.pos[0], event.pos[1], event.pos[2]),
        world_id_for("minecraft:overworld"),
        0,
        offers,
    );
    dispatch_observe(ctx, &mut sdk_event);
    for (index, offer) in sdk_event.offers.iter().enumerate() {
        (*event.costs)[index] = offer
            .as_ref()
            .map_or(0, |offer| i32::try_from(offer.cost).unwrap_or(i32::MAX));
    }
}

pub fn on_player_enchant_item(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PlayerEnchantItemEvent<'_>,
) {
    let item = {
        let host = ctx.host();
        let host_ref: &dyn Host = &*host;
        sdk_item_from_mod(host_ref, event.item)
    };
    let Some(item) = item else {
        return;
    };
    let enchants = event
        .enchantments
        .iter()
        .filter_map(|(id, level)| {
            NamespacedKey::parse(id.as_ref())
                .ok()
                .map(|key| (key, *level))
        })
        .collect();
    let mut sdk_event = EnchantItemEvent::new(
        PlayerId::new(event.player),
        item,
        BlockPos::new(0, 0, 0),
        world_id_for("minecraft:overworld"),
        0,
        enchants,
        0,
    );
    dispatch_cancellable(ctx, &mut sdk_event);
}

pub fn on_enchant_item(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::EnchantItemEvent<'_>,
) {
    let item = {
        let host = ctx.host();
        let host_ref: &dyn Host = &*host;
        sdk_item_from_mod(host_ref, event.item)
    };
    let Some(item) = item else {
        return;
    };
    let mut sdk_event = EnchantItemEvent::new(
        PlayerId::new(event.player),
        item,
        BlockPos::new(event.pos[0], event.pos[1], event.pos[2]),
        world_id_for("minecraft:overworld"),
        u32::try_from(event.levels).unwrap_or(0),
        Vec::new(),
        0,
    );
    dispatch_cancellable(ctx, &mut sdk_event);
}

pub fn on_dropped_by_player(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::OnDroppedByPlayerEvent<'_>,
) -> bool {
    let item = ctx
        .shared_host()
        .and_then(|host_ref| sdk_item_from_mod(host_ref, event.stack))
        .unwrap_or_else(empty_item_stack);
    let mut sdk_event = PlayerDropItemEvent {
        player: PlayerId::new(event.player.uuid()),
        item,
        cancelled: false,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    let suppressed = ctx.state.aux.inventory_tx.end_click_event();
    let _ = ctx.state.aux.inventory_tx.take_click_suppressed();
    sdk_event.cancelled || suppressed
}

pub fn on_right_click_block(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::RightClickBlockEvent<'_>,
) {
    let item = event.click.stack.and_then(|stack| {
        let host = ctx.host();
        let host_ref: &dyn Host = &*host;
        sdk_item_from_mod(host_ref, stack)
    });
    let click = event.click;
    let mut sdk_event = PlayerInteractEvent {
        player: PlayerId::new(click.player),
        world: world_id_for(click.dimension.key().id()),
        action: InteractAction::RightClickBlock,
        hand: equipment_slot_from_hand(click.hand),
        clicked_block: Some(BlockPos::new(click.pos[0], click.pos[1], click.pos[2])),
        block_face: block_face_from_array(click.hit.face),
        item,
        use_interacted_block: tri_state_to_event_result(*event.use_block),
        use_item_in_hand: tri_state_to_event_result(*event.use_item),
    };
    let initial_cancel = event.cancelled;
    dispatch_cancellable(ctx, &mut sdk_event);
    *event.use_block = event_result_to_tri_state(sdk_event.use_interacted_block);
    *event.use_item = event_result_to_tri_state(sdk_event.use_item_in_hand);
    event.cancelled = sdk_event.use_interacted_block == EventResult::Deny
        && sdk_event.use_item_in_hand == EventResult::Deny;
    if event.cancelled && !initial_cancel {
        *event.cancellation_result = mod_api::InteractionResult::Fail;
    }
}

pub fn on_right_click_item(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::RightClickItemEvent<'_>,
) {
    let item = {
        let host = ctx.host();
        let host_ref: &dyn Host = &*host;
        sdk_item_from_mod(host_ref, event.click.stack)
    };
    let click = event.click;
    let denied = event.cancelled;
    let result = if denied {
        EventResult::Deny
    } else {
        EventResult::Default
    };
    let mut sdk_event = PlayerInteractEvent {
        player: PlayerId::new(click.player),
        world: world_id_for(click.dimension.key().id()),
        action: InteractAction::RightClickAir,
        hand: equipment_slot_from_hand(click.hand),
        clicked_block: None,
        block_face: None,
        item,
        use_interacted_block: result,
        use_item_in_hand: result,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.use_interacted_block == EventResult::Deny
        && sdk_event.use_item_in_hand == EventResult::Deny;
    if event.cancelled && !denied {
        *event.cancellation_result = mod_api::InteractionResult::Fail;
    }
}

pub fn on_left_click_block(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::LeftClickBlockEvent,
) {
    let mut sdk_event = PlayerInteractEvent {
        player: acting_player_id(ctx),
        world: world_id_for("minecraft:overworld"),
        action: InteractAction::LeftClickBlock,
        hand: EquipmentSlot::Hand,
        clicked_block: Some(BlockPos::new(event.pos[0], event.pos[1], event.pos[2])),
        block_face: block_face_from_array(event.face),
        item: None,
        use_interacted_block: if event.cancelled {
            EventResult::Deny
        } else {
            EventResult::Default
        },
        use_item_in_hand: if event.cancelled {
            EventResult::Deny
        } else {
            EventResult::Default
        },
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.use_interacted_block == EventResult::Deny
        && sdk_event.use_item_in_hand == EventResult::Deny;
}

pub fn on_entity_interact_specific(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::EntityInteractSpecificEvent<'_>,
) {
    let mut sdk_event = PlayerInteractEntityEvent {
        player: acting_player_id(ctx),
        entity: EntityId::new(u64::from(event.entity.max(0) as u32)),
        hand: EquipmentSlot::Hand,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_entity_interact(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::EntityInteractEvent<'_>,
) -> Option<mod_api::InteractionResult> {
    let mut sdk_event = PlayerInteractEntityEvent {
        player: acting_player_id(ctx),
        entity: EntityId::new(u64::from(event.entity.max(0) as u32)),
        hand: equipment_slot_from_hand(event.hand),
        cancelled: false,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    sdk_event
        .cancelled
        .then_some(mod_api::InteractionResult::Fail)
}
