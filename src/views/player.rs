//! SDK `Player` view over a scoped bridge host borrow.

use std::collections::HashMap;

use mod_api::{
    Host, MenuRef as ModMenuRef, MenuReplace, PlayerAbilities as ModPlayerAbilities,
    PlayerBodyRef as ModPlayerBodyRef, PlayerRef as ModPlayerRef, Pose as ModPose, ServerHost,
    Text,
};
use sunrise_plugin_sdk::admin::ResourcePackRequest;
use sunrise_plugin_sdk::attribute::{Attribute, AttributeInstance};
use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::component_json;
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::feedback::Title;
use sunrise_plugin_sdk::identity::{InventoryId, PlayerId, PlayerRef as SdkPlayerRef};
use sunrise_plugin_sdk::inventory::{Inventory, InventoryKind, InventoryView};
use sunrise_plugin_sdk::item::{ItemStack, MaterialId};
use sunrise_plugin_sdk::pdc::PersistentDataContainer;
use sunrise_plugin_sdk::player::Player;
use sunrise_plugin_sdk::potion::{PotionEffect, PotionEffectType};
use sunrise_plugin_sdk::spatial::{Location, Vec3};
use sunrise_plugin_sdk::world_services::GameMode;

use super::entity::{
    flush_living_attributes, load_living_snapshot, mod_stack_view_to_sdk, sdk_effect_to_mod,
    sdk_stack_to_mod,
};
use super::{default_abilities, mod_game_mode_to_sdk, sdk_game_mode_to_mod};
use crate::host::players::NativePlayerHandle;
use crate::host::worlds::world_id_for;

fn load_player_inventory(host: &dyn Host, player: ModPlayerRef) -> Inventory {
    let kind = InventoryKind::Player;
    let size = kind.size();
    let slots = player
        .with_inventory(host, |view| {
            let mut slots = vec![None; size];
            for (slot, stack) in view.iter() {
                if let Some(target) = slots.get_mut(slot as usize) {
                    *target = mod_stack_view_to_sdk(host, &stack);
                }
            }
            slots
        })
        .unwrap_or_else(|| vec![None; size]);
    let mut inventory = Inventory::new(kind);
    let _ = inventory.set_contents(slots);
    inventory
}

fn load_ender_chest(host: &dyn Host, player: ModPlayerRef) -> Inventory {
    let kind = InventoryKind::EnderChest;
    let size = kind.size();
    let slots = player
        .with_ender_chest(host, |view| {
            let mut slots = vec![None; size];
            for (slot, stack) in view.iter() {
                if let Some(target) = slots.get_mut(slot as usize) {
                    *target = mod_stack_view_to_sdk(host, &stack);
                }
            }
            slots
        })
        .unwrap_or_else(|| vec![None; size]);
    let mut inventory = Inventory::new(kind);
    let _ = inventory.set_contents(slots);
    inventory
}

/// SDK `Player` view over a scoped bridge host borrow and a live player handle.
pub struct PlayerView<'a> {
    host: &'a mut dyn ServerHost,
    handle: NativePlayerHandle,
    inventory: Inventory,
    original_inventory: Vec<Option<ItemStack>>,
    ender_chest: Inventory,
    original_ender_chest: Vec<Option<ItemStack>>,
    pdc: PersistentDataContainer,
    attributes: HashMap<Attribute, AttributeInstance>,
    original_attributes: HashMap<Attribute, AttributeInstance>,
    potion_effects: Vec<PotionEffect>,
    tab_header: Option<Component>,
    tab_footer: Option<Component>,
    list_name: Option<Component>,
    open_view: Option<InventoryView>,
    open_menu: Option<ModMenuRef>,
    open_original_items: Vec<Option<ItemStack>>,
}

impl<'a> PlayerView<'a> {
    pub fn new(host: &'a mut dyn ServerHost, player: ModPlayerRef) -> Option<Self> {
        let handle = NativePlayerHandle::new(player);
        let (snapshot, inventory, ender_chest) = {
            let host_ref: &dyn Host = &*host;
            let entity = handle.body(host_ref)?.entity();
            (
                load_living_snapshot(host_ref, entity),
                load_player_inventory(host_ref, handle.player()),
                load_ender_chest(host_ref, handle.player()),
            )
        };
        let original_inventory = inventory.get_contents();
        let original_ender_chest = ender_chest.get_contents();
        let original_attributes = snapshot.attributes.clone();
        Some(Self {
            host,
            handle,
            inventory,
            original_inventory,
            ender_chest,
            original_ender_chest,
            pdc: PersistentDataContainer::new(),
            attributes: snapshot.attributes,
            original_attributes,
            potion_effects: snapshot.potion_effects,
            tab_header: None,
            tab_footer: None,
            list_name: None,
            open_view: None,
            open_menu: None,
            open_original_items: Vec::new(),
        })
    }

    fn host_ref(&self) -> &dyn Host {
        &*self.host
    }

    fn player(&self) -> ModPlayerRef {
        self.handle.player()
    }

    fn body(&self) -> Option<ModPlayerBodyRef> {
        self.handle.body(self.host_ref())
    }

    fn entity(&self) -> Option<mod_api::EntityRef> {
        self.body().map(ModPlayerBodyRef::entity)
    }

    fn current_abilities(&self) -> ModPlayerAbilities {
        self.player()
            .abilities(self.host_ref())
            .unwrap_or_else(default_abilities)
    }

    fn update_abilities(&mut self, update: impl FnOnce(&mut ModPlayerAbilities)) {
        let mut abilities = self
            .player()
            .abilities(&*self.host)
            .unwrap_or_else(default_abilities);
        update(&mut abilities);
        let _ = self.player().set_abilities(&mut *self.host, abilities);
    }

    fn flush_open_view_items(&mut self) -> SdkResult<()> {
        let Some(view) = self.open_view.as_ref() else {
            return Ok(());
        };
        let Some(menu) = self.open_menu else {
            return Ok(());
        };
        let current = view.top.get_contents();
        if current == self.open_original_items {
            return Ok(());
        }
        let rows = view.top.size().div_ceil(9).clamp(1, 6);
        let total = rows * 9;
        let mut items = vec![None; total];
        let mut next_original = self.open_original_items.clone();
        for (index, item) in items.iter_mut().enumerate() {
            match current.get(index).and_then(Option::as_ref) {
                None => {
                    *item = None;
                    if let Some(slot) = next_original.get_mut(index) {
                        *slot = None;
                    }
                }
                Some(stack) => {
                    if let Some(native) = sdk_stack_to_mod(self.host_ref(), stack) {
                        *item = Some(native);
                        if let Some(slot) = next_original.get_mut(index) {
                            *slot = Some(stack.clone());
                        }
                    } else if let Some(original) =
                        self.open_original_items.get(index).and_then(Option::as_ref)
                    {
                        *item =
                            Some(sdk_stack_to_mod(self.host_ref(), original).ok_or_else(|| {
                                SdkError::InvalidArgument(
                                    "menu item stack cannot be represented".to_owned(),
                                )
                            })?);
                    }
                }
            }
        }
        menu.set_items(&mut *self.host, items).map_err(|error| {
            SdkError::Unsupported(format!("menu item write was refused: {error:?}"))
        })?;
        self.open_original_items = next_original;
        Ok(())
    }

    fn flush_inventory(&mut self) -> SdkResult<()> {
        let current = self.inventory.get_contents();
        for slot in 0..current.len() {
            if self.original_inventory.get(slot) == current.get(slot) {
                continue;
            }
            let native = match &current[slot] {
                None => None,
                Some(stack) => match sdk_stack_to_mod(self.host_ref(), stack) {
                    Some(native) => Some(native),
                    None => continue,
                },
            };
            self.player()
                .set_inventory_slot(&mut *self.host, slot as u32, native)
                .map_err(|error| {
                    SdkError::Unsupported(format!(
                        "inventory slot {slot} write was refused: {error:?}"
                    ))
                })?;
            if let Some(original) = self.original_inventory.get_mut(slot) {
                *original = current[slot].clone();
            }
        }
        Ok(())
    }

    fn flush_ender_chest(&mut self) -> SdkResult<()> {
        let current = self.ender_chest.get_contents();
        for slot in 0..current.len() {
            if self.original_ender_chest.get(slot) == current.get(slot) {
                continue;
            }
            let native = match &current[slot] {
                None => None,
                Some(stack) => match sdk_stack_to_mod(self.host_ref(), stack) {
                    Some(native) => Some(native),
                    None => continue,
                },
            };
            self.player()
                .set_ender_chest_slot(&mut *self.host, slot as u32, native)
                .map_err(|error| {
                    SdkError::Unsupported(format!(
                        "ender chest slot {slot} write was refused: {error:?}"
                    ))
                })?;
            if let Some(original) = self.original_ender_chest.get_mut(slot) {
                *original = current[slot].clone();
            }
        }
        Ok(())
    }
}

impl Drop for PlayerView<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        let _ = self.flush_open_view_items();
        let _ = self.flush_inventory();
        let _ = self.flush_ender_chest();
        if let Some(entity) = self.entity() {
            flush_living_attributes(
                &mut *self.host,
                entity,
                &self.attributes,
                &self.original_attributes,
            );
        }
    }
}

impl Player for PlayerView<'_> {
    fn id(&self) -> PlayerId {
        self.handle.uuid()
    }

    fn name(&self) -> &str {
        self.player().name(self.host_ref()).unwrap_or("")
    }

    fn player_ref(&self) -> SdkPlayerRef {
        self.handle.to_sdk(self.host_ref())
    }

    fn location(&self) -> Location {
        let host = self.host_ref();
        let world = world_id_for(
            self.player()
                .level(host)
                .map(|level| level.dimension_id())
                .unwrap_or("minecraft:overworld"),
        );
        let entity = self.entity();
        let [x, y, z] = entity
            .and_then(|entity| entity.position(host))
            .unwrap_or([0.0; 3]);
        let [yaw, pitch] = entity
            .and_then(|entity| entity.rotation(host))
            .unwrap_or([0.0; 2]);
        Location::new(world, x, y, z, yaw, pitch)
    }

    fn teleport(&mut self, dest: Location) -> SdkResult<()> {
        let Some(entity) = self.entity() else {
            return Err(SdkError::Unsupported(
                "player body is unavailable".to_owned(),
            ));
        };
        if entity.teleport_to(
            &mut *self.host,
            [dest.x, dest.y, dest.z],
            Some([dest.yaw, dest.pitch]),
        ) {
            Ok(())
        } else {
            Err(SdkError::Unsupported(
                "player teleport was refused".to_owned(),
            ))
        }
    }

    fn game_mode(&self) -> GameMode {
        self.player()
            .game_mode(self.host_ref())
            .map(mod_game_mode_to_sdk)
            .unwrap_or(GameMode::Survival)
    }

    fn set_game_mode(&mut self, mode: GameMode) {
        let _ = self
            .player()
            .set_game_mode(&mut *self.host, sdk_game_mode_to_mod(mode));
    }

    fn health(&self) -> f64 {
        let host = self.host_ref();
        self.entity()
            .and_then(|entity| host.living(entity))
            .and_then(|living| living.health(host))
            .map(f64::from)
            .unwrap_or(0.0)
    }

    fn set_health(&mut self, health: f64) -> SdkResult<()> {
        if !health.is_finite() {
            return Err(SdkError::InvalidArgument(
                "health must be finite".to_owned(),
            ));
        }
        let living = self
            .entity()
            .and_then(|entity| self.host_ref().living(entity));
        let applied = living
            .map(|living| living.set_health(&mut *self.host, health as f32))
            .unwrap_or(false);
        if applied {
            Ok(())
        } else {
            Err(SdkError::Unsupported("health write was refused".to_owned()))
        }
    }

    fn food_level(&self) -> u8 {
        self.player()
            .food(self.host_ref())
            .map(|food| food.level.clamp(0, 20) as u8)
            .unwrap_or(0)
    }

    fn set_food_level(&mut self, level: u8) {
        let _ = self
            .player()
            .set_food_level(&mut *self.host, i32::from(level.min(20)));
    }

    fn inventory(&self) -> &Inventory {
        &self.inventory
    }

    fn inventory_mut(&mut self) -> &mut Inventory {
        &mut self.inventory
    }

    fn send_component(&mut self, msg: &Component) {
        let text = Text::literal(msg.to_plain_text());
        let _ = self.player().tell(&mut *self.host, text);
    }

    fn kick(&mut self, reason: &Component) {
        let text = Text::literal(reason.to_plain_text());
        let _ = self.player().disconnect(&mut *self.host, text);
    }

    fn is_online(&self) -> bool {
        self.player().level(self.host_ref()).is_some()
    }

    fn exp_level(&self) -> u32 {
        self.player()
            .experience(self.host_ref())
            .map(|experience| experience.level.max(0) as u32)
            .unwrap_or(0)
    }

    fn set_exp_level(&mut self, level: u32) {
        let _ = self
            .player()
            .set_experience_levels(&mut *self.host, level.min(i32::MAX as u32) as i32);
    }

    fn exp_progress(&self) -> f32 {
        self.player()
            .experience(self.host_ref())
            .map(|experience| experience.progress)
            .unwrap_or(0.0)
    }

    fn set_exp_progress(&mut self, progress: f32) -> SdkResult<()> {
        if !progress.is_finite() || !(0.0..=1.0).contains(&progress) {
            return Err(SdkError::InvalidProgress(format!("{progress}")));
        }
        if let Some(needed) = self.player().xp_needed_for_next_level(self.host_ref())
            && needed > 0
        {
            let points = (progress * needed as f32).round() as i32;
            let _ = self.player().set_experience_points(&mut *self.host, points);
        }
        Ok(())
    }

    fn total_experience(&self) -> u32 {
        self.player()
            .experience(self.host_ref())
            .map(|experience| experience.total.max(0) as u32)
            .unwrap_or(0)
    }

    fn set_total_experience(&mut self, total: u32) {
        let _ = self
            .player()
            .set_total_experience(&mut *self.host, total.min(i32::MAX as u32) as i32);
    }

    fn get_cooldown(&self, material: &MaterialId) -> u32 {
        let group = material.to_string();
        self.player()
            .item_cooldowns(self.host_ref())
            .and_then(|cooldowns| cooldowns.into_iter().find(|entry| entry.group == group))
            .map(|entry| entry.ticks_left.max(0) as u32)
            .unwrap_or(0)
    }

    fn set_cooldown(&mut self, material: MaterialId, ticks: u32) {
        let group = material.to_string();
        let _ = self.player().set_item_cooldown(
            &mut *self.host,
            &group,
            ticks.min(i32::MAX as u32) as i32,
        );
    }

    fn has_cooldown(&self, material: &MaterialId) -> bool {
        self.get_cooldown(material) > 0
    }

    fn allow_flight(&self) -> bool {
        self.current_abilities().may_fly
    }

    fn set_allow_flight(&mut self, allow: bool) {
        self.update_abilities(|abilities| abilities.may_fly = allow);
    }

    fn is_flying(&self) -> bool {
        self.current_abilities().flying
    }

    fn set_flying(&mut self, flying: bool) {
        self.update_abilities(|abilities| abilities.flying = flying);
    }

    fn fly_speed(&self) -> f32 {
        self.current_abilities().fly_speed
    }

    fn set_fly_speed(&mut self, speed: f32) -> SdkResult<()> {
        if !speed.is_finite() || speed < 0.0 {
            return Err(SdkError::InvalidArgument(
                "fly speed must be finite and non-negative".to_owned(),
            ));
        }
        self.update_abilities(|abilities| abilities.fly_speed = speed);
        Ok(())
    }

    fn walk_speed(&self) -> f32 {
        self.current_abilities().walk_speed
    }

    fn set_walk_speed(&mut self, speed: f32) -> SdkResult<()> {
        if !speed.is_finite() || speed < 0.0 {
            return Err(SdkError::InvalidArgument(
                "walk speed must be finite and non-negative".to_owned(),
            ));
        }
        self.update_abilities(|abilities| abilities.walk_speed = speed);
        Ok(())
    }

    fn tab_list_header(&self) -> Option<&Component> {
        self.tab_header.as_ref()
    }

    fn tab_list_footer(&self) -> Option<&Component> {
        self.tab_footer.as_ref()
    }

    fn set_tab_list_header_footer(&mut self, header: Option<Component>, footer: Option<Component>) {
        let header_text = Text::literal(
            header
                .as_ref()
                .map(Component::to_plain_text)
                .unwrap_or_default(),
        );
        let footer_text = Text::literal(
            footer
                .as_ref()
                .map(Component::to_plain_text)
                .unwrap_or_default(),
        );
        let _ = self
            .player()
            .tab_list(&mut *self.host, &header_text, &footer_text);
        self.tab_header = header;
        self.tab_footer = footer;
    }

    fn player_list_name(&self) -> Option<&Component> {
        self.list_name.as_ref()
    }

    fn set_player_list_name(&mut self, name: Option<Component>) {
        let plain = name.as_ref().map(Component::to_plain_text);
        if self
            .player()
            .set_nickname(&mut *self.host, plain.as_deref())
        {
            self.list_name = name;
        }
    }

    fn ping_ms(&self) -> u32 {
        self.player()
            .latency(self.host_ref())
            .ok()
            .map(|latency| latency.max(0) as u32)
            .unwrap_or(0)
    }

    fn locale(&self) -> &str {
        self.player().language(self.host_ref()).unwrap_or("en_us")
    }

    fn send_resource_pack(&mut self, req: ResourcePackRequest) {
        let _ = req;
    }

    fn open_inventory(&mut self, inventory: Inventory, title: Component) -> SdkResult<InventoryId> {
        if self.open_view.is_some() {
            self.flush_open_view_items()?;
        }
        let title_component = inventory.title().cloned().unwrap_or(title);
        let rows = inventory.size().div_ceil(9).clamp(1, 6) as u8;
        let mut items = vec![None; usize::from(rows) * 9];
        for (index, stack) in inventory.get_contents().iter().enumerate() {
            if index < items.len() {
                items[index] = match stack {
                    Some(stack) => {
                        Some(sdk_stack_to_mod(self.host_ref(), stack).ok_or_else(|| {
                            SdkError::InvalidArgument(
                                "inventory stack cannot be represented".to_owned(),
                            )
                        })?)
                    }
                    None => None,
                };
            }
        }
        let native_title = Text::literal(title_component.to_plain_text());
        let player = self.player();
        let menu = match player.open_chest_menu(
            &mut *self.host,
            rows,
            native_title,
            items,
            MenuReplace::CloseFirst,
        ) {
            Ok(menu) => menu,
            Err(_) => {
                return Err(SdkError::Unsupported(
                    "opening inventories was refused".to_owned(),
                ));
            }
        };
        let id = menu
            .container_id(self.host_ref())
            .filter(|id| *id > 0)
            .map(|id| InventoryId::new(id as u64))
            .unwrap_or_else(|| inventory.id());
        let top = inventory.with_id(id);
        self.open_original_items = top.get_contents();
        self.open_view = Some(InventoryView {
            viewer: self.id(),
            top,
            bottom_kind: InventoryKind::Player,
            title: title_component,
        });
        self.open_menu = Some(menu);
        Ok(id)
    }

    fn close_inventory(&mut self) {
        let _ = self.flush_open_view_items();
        if let Some(menu) = self.open_menu.take() {
            let _ = menu.close_container(&mut *self.host);
        }
        self.open_view = None;
        self.open_original_items.clear();
    }

    fn open_view(&self) -> Option<&InventoryView> {
        self.open_view.as_ref()
    }

    fn open_view_mut(&mut self) -> Option<&mut InventoryView> {
        self.open_view.as_mut()
    }

    fn ender_chest(&self) -> &Inventory {
        &self.ender_chest
    }

    fn ender_chest_mut(&mut self) -> &mut Inventory {
        &mut self.ender_chest
    }

    fn has_permission(&self, node: &str) -> bool {
        let _ = node;
        self.player()
            .permission_level(self.host_ref())
            .map(|level| level > 0)
            .unwrap_or(false)
    }

    fn is_op(&self) -> bool {
        self.player()
            .permission_level(self.host_ref())
            .map(|level| level >= 2)
            .unwrap_or(false)
    }

    fn set_op(&mut self, op: bool) {
        let _ = op;
    }

    fn pdc(&self) -> &PersistentDataContainer {
        &self.pdc
    }

    fn pdc_mut(&mut self) -> &mut PersistentDataContainer {
        &mut self.pdc
    }

    fn potion_effects(&self) -> &[PotionEffect] {
        &self.potion_effects
    }

    fn add_potion_effect(&mut self, effect: PotionEffect) {
        if let Some(existing) = self
            .potion_effects
            .iter_mut()
            .find(|current| current.effect_type() == effect.effect_type())
        {
            *existing = effect.clone();
        } else {
            self.potion_effects.push(effect.clone());
        }
        let Some(living) = self
            .entity()
            .and_then(|entity| self.host_ref().living(entity))
        else {
            return;
        };
        if let Some(native) = sdk_effect_to_mod(self.host_ref(), &effect) {
            let _ = living.add_effect(&mut *self.host, &native);
        }
    }

    fn remove_potion_effect(&mut self, kind: &PotionEffectType) {
        self.potion_effects
            .retain(|effect| effect.effect_type() != kind);
        let id = kind.to_string();
        let living = self
            .entity()
            .and_then(|entity| self.host_ref().living(entity));
        let key = self.host_ref().effect_key(&id);
        if let (Some(living), Some(key)) = (living, key) {
            let _ = living.remove_effect(&mut *self.host, key);
        }
    }

    fn attribute(&self, attr: Attribute) -> Option<&AttributeInstance> {
        self.attributes.get(&attr)
    }

    fn attribute_mut(&mut self, attr: Attribute) -> Option<&mut AttributeInstance> {
        self.attributes.get_mut(&attr)
    }

    fn velocity(&self) -> Vec3 {
        self.entity()
            .and_then(|entity| entity.delta_movement(self.host_ref()))
            .map(|[x, y, z]| Vec3::new(x, y, z))
            .unwrap_or_default()
    }

    fn set_velocity(&mut self, v: Vec3) {
        let Some(entity) = self.entity() else {
            return;
        };
        let _ = entity.set_delta_movement(&mut *self.host, [v.x, v.y, v.z]);
        let _ = entity.sync_velocity(&mut *self.host);
    }

    fn is_sneaking(&self) -> bool {
        self.entity()
            .and_then(|entity| entity.is_crouching(self.host_ref()))
            .unwrap_or(false)
    }

    fn set_sneaking(&mut self, sneaking: bool) {
        let pose = if sneaking {
            ModPose::Crouching
        } else {
            ModPose::Standing
        };
        let Some(entity) = self.entity() else {
            return;
        };
        let _ = entity.set_pose(&mut *self.host, pose, sneaking);
    }

    fn eye_location(&self) -> Location {
        let host = self.host_ref();
        let world = world_id_for(
            self.player()
                .level(host)
                .map(|level| level.dimension_id())
                .unwrap_or("minecraft:overworld"),
        );
        let entity = self.entity();
        let [x, y, z] = entity
            .and_then(|entity| entity.eye_position(host))
            .unwrap_or([0.0; 3]);
        let [yaw, pitch] = entity
            .and_then(|entity| entity.rotation(host))
            .unwrap_or([0.0; 2]);
        Location::new(world, x, y, z, yaw, pitch)
    }

    fn is_vanished(&self) -> bool {
        self.player()
            .hidden(self.host_ref())
            .ok()
            .flatten()
            .is_some()
    }

    fn set_vanished(&mut self, vanished: bool) {
        let _ = self
            .player()
            .hide(&mut *self.host, if vanished { Some(0) } else { None });
    }

    fn ip_address(&self) -> Option<&str> {
        self.player().address(self.host_ref())
    }

    fn perform_command(&mut self, cmd: &str) -> SdkResult<bool> {
        let command = cmd.trim().trim_start_matches('/');
        if command.is_empty() {
            return Err(SdkError::InvalidArgument(
                "command must not be empty".to_owned(),
            ));
        }
        Ok(self.host.commands().run_command(command))
    }

    fn send_action_bar(&mut self, msg: &Component) {
        let text = Text::literal(msg.to_plain_text());
        let _ = self.player().action_bar(&mut *self.host, text);
    }

    fn send_title(&mut self, title: &Title) {
        let Some(name) = self.player().name(self.host_ref()).map(str::to_owned) else {
            return;
        };
        let times = format!(
            "/title {name} times {} {} {}",
            title.fade_in_ticks, title.stay_ticks, title.fade_out_ticks
        );
        let subtitle = format!(
            "/title {name} subtitle {}",
            component_json::to_mc_json(&title.subtitle)
        );
        let title_line = format!(
            "/title {name} title {}",
            component_json::to_mc_json(&title.title)
        );
        let commands = self.host.commands();
        let _ = commands.run_command(&times);
        let _ = commands.run_command(&subtitle);
        let _ = commands.run_command(&title_line);
    }
}
