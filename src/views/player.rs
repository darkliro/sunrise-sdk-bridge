//! SDK `Player` view over a scoped bridge host borrow.

use mod_api::{
    Host, PlayerAbilities as ModPlayerAbilities, PlayerRef as ModPlayerRef, ServerHost, Text,
};
use sunrise_plugin_sdk::admin::ResourcePackRequest;
use sunrise_plugin_sdk::attribute::{Attribute, AttributeInstance};
use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::feedback::Title;
use sunrise_plugin_sdk::identity::{InventoryId, PlayerId, PlayerRef as SdkPlayerRef};
use sunrise_plugin_sdk::inventory::{Inventory, InventoryKind, InventoryView};
use sunrise_plugin_sdk::item::MaterialId;
use sunrise_plugin_sdk::pdc::PersistentDataContainer;
use sunrise_plugin_sdk::player::Player;
use sunrise_plugin_sdk::potion::{PotionEffect, PotionEffectType};
use sunrise_plugin_sdk::spatial::{Location, Vec3};
use sunrise_plugin_sdk::world_services::GameMode;

use super::{default_abilities, mod_game_mode_to_sdk, sdk_game_mode_to_mod};
use crate::host::worlds::world_id_for;

/// SDK `Player` view over a scoped bridge host borrow and a live player handle.
pub struct PlayerView<'a> {
    host: &'a mut dyn ServerHost,
    player: ModPlayerRef,
    inventory: Inventory,
    ender_chest: Inventory,
    pdc: PersistentDataContainer,
    tab_header: Option<Component>,
    tab_footer: Option<Component>,
    list_name: Option<Component>,
    potion_effects: Vec<PotionEffect>,
}

impl<'a> PlayerView<'a> {
    pub fn new(host: &'a mut dyn ServerHost, player: ModPlayerRef) -> Self {
        Self {
            host,
            player,
            inventory: Inventory::new(InventoryKind::Player),
            ender_chest: Inventory::new(InventoryKind::EnderChest),
            pdc: PersistentDataContainer::new(),
            tab_header: None,
            tab_footer: None,
            list_name: None,
            potion_effects: Vec::new(),
        }
    }

    fn host_ref(&self) -> &dyn Host {
        &*self.host
    }

    fn current_abilities(&self) -> ModPlayerAbilities {
        self.player
            .abilities(self.host_ref())
            .unwrap_or_else(default_abilities)
    }

    fn update_abilities(&mut self, update: impl FnOnce(&mut ModPlayerAbilities)) {
        let mut abilities = self
            .player
            .abilities(&*self.host)
            .unwrap_or_else(default_abilities);
        update(&mut abilities);
        let _ = self.player.set_abilities(&mut *self.host, abilities);
    }
}

impl Player for PlayerView<'_> {
    fn id(&self) -> PlayerId {
        PlayerId::new(self.player.uuid())
    }

    fn name(&self) -> &str {
        self.player.name(self.host_ref()).unwrap_or("")
    }

    fn player_ref(&self) -> SdkPlayerRef {
        let name = self.player.name(self.host_ref()).unwrap_or("").to_owned();
        SdkPlayerRef::new(PlayerId::new(self.player.uuid()), name)
    }

    fn location(&self) -> Location {
        let host = self.host_ref();
        let world = world_id_for(
            self.player
                .level(host)
                .map(|level| level.dimension_id())
                .unwrap_or("minecraft:overworld"),
        );
        let entity = self.player.entity();
        let [x, y, z] = entity.position(host).unwrap_or([0.0; 3]);
        let [yaw, pitch] = entity.rotation(host).unwrap_or([0.0; 2]);
        Location::new(world, x, y, z, yaw, pitch)
    }

    fn teleport(&mut self, dest: Location) -> SdkResult<()> {
        if self.player.entity().teleport_to(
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
        self.player
            .game_mode(self.host_ref())
            .map(mod_game_mode_to_sdk)
            .unwrap_or(GameMode::Survival)
    }

    fn set_game_mode(&mut self, mode: GameMode) {
        let _ = self
            .player
            .set_game_mode(&mut *self.host, sdk_game_mode_to_mod(mode));
    }

    fn health(&self) -> f64 {
        let host = self.host_ref();
        host.living(self.player.entity())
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
        let living = self.host_ref().living(self.player.entity());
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
        self.player
            .food(self.host_ref())
            .map(|food| food.level.clamp(0, 20) as u8)
            .unwrap_or(0)
    }

    fn set_food_level(&mut self, level: u8) {
        let _ = self
            .player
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
        let _ = self.player.tell(&mut *self.host, text);
    }

    fn kick(&mut self, reason: &Component) {
        let text = Text::literal(reason.to_plain_text());
        let _ = self.player.disconnect(&mut *self.host, text);
    }

    fn is_online(&self) -> bool {
        self.player.level(self.host_ref()).is_some()
    }

    fn exp_level(&self) -> u32 {
        self.player
            .experience(self.host_ref())
            .map(|experience| experience.level.max(0) as u32)
            .unwrap_or(0)
    }

    fn set_exp_level(&mut self, level: u32) {
        let _ = self
            .player
            .set_experience_levels(&mut *self.host, level.min(i32::MAX as u32) as i32);
    }

    fn exp_progress(&self) -> f32 {
        self.player
            .experience(self.host_ref())
            .map(|experience| experience.progress)
            .unwrap_or(0.0)
    }

    fn set_exp_progress(&mut self, progress: f32) -> SdkResult<()> {
        if !progress.is_finite() || !(0.0..=1.0).contains(&progress) {
            return Err(SdkError::InvalidProgress(format!("{progress}")));
        }
        if let Some(needed) = self.player.xp_needed_for_next_level(self.host_ref()) {
            if needed > 0 {
                let points = (progress * needed as f32).round() as i32;
                let _ = self.player.set_experience_points(&mut *self.host, points);
            }
        }
        Ok(())
    }

    fn total_experience(&self) -> u32 {
        self.player
            .experience(self.host_ref())
            .map(|experience| experience.total.max(0) as u32)
            .unwrap_or(0)
    }

    fn set_total_experience(&mut self, total: u32) {
        let _ = self
            .player
            .set_total_experience(&mut *self.host, total.min(i32::MAX as u32) as i32);
    }

    fn get_cooldown(&self, material: &MaterialId) -> u32 {
        let group = material.to_string();
        self.player
            .item_cooldowns(self.host_ref())
            .and_then(|cooldowns| cooldowns.into_iter().find(|entry| entry.group == group))
            .map(|entry| entry.ticks_left.max(0) as u32)
            .unwrap_or(0)
    }

    fn set_cooldown(&mut self, material: MaterialId, ticks: u32) {
        let group = material.to_string();
        let _ = self.player.set_item_cooldown(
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
            .player
            .tab_list(&mut *self.host, &header_text, &footer_text);
        self.tab_header = header;
        self.tab_footer = footer;
    }

    fn player_list_name(&self) -> Option<&Component> {
        self.list_name.as_ref()
    }

    fn set_player_list_name(&mut self, name: Option<Component>) {
        let plain = name.as_ref().map(Component::to_plain_text);
        if self.player.set_nickname(&mut *self.host, plain.as_deref()) {
            self.list_name = name;
        }
    }

    fn ping_ms(&self) -> u32 {
        self.player
            .latency(self.host_ref())
            .ok()
            .map(|latency| latency.max(0) as u32)
            .unwrap_or(0)
    }

    fn locale(&self) -> &str {
        "en_us"
    }

    fn send_resource_pack(&mut self, req: ResourcePackRequest) {
        let _ = req;
    }

    fn open_inventory(&mut self, inventory: Inventory, title: Component) -> SdkResult<InventoryId> {
        let _ = (inventory, title);
        Err(SdkError::Unsupported(
            "opening inventories from the bridge is not supported".to_owned(),
        ))
    }

    fn close_inventory(&mut self) {}

    fn open_view(&self) -> Option<&InventoryView> {
        None
    }

    fn open_view_mut(&mut self) -> Option<&mut InventoryView> {
        None
    }

    fn ender_chest(&self) -> &Inventory {
        &self.ender_chest
    }

    fn ender_chest_mut(&mut self) -> &mut Inventory {
        &mut self.ender_chest
    }

    fn has_permission(&self, node: &str) -> bool {
        let _ = node;
        self.player
            .permission_level(self.host_ref())
            .map(|level| level > 0)
            .unwrap_or(false)
    }

    fn is_op(&self) -> bool {
        self.player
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
        self.potion_effects.push(effect);
    }

    fn remove_potion_effect(&mut self, kind: &PotionEffectType) {
        let _ = kind;
    }

    fn attribute(&self, attr: Attribute) -> Option<&AttributeInstance> {
        let _ = attr;
        None
    }

    fn attribute_mut(&mut self, attr: Attribute) -> Option<&mut AttributeInstance> {
        let _ = attr;
        None
    }

    fn velocity(&self) -> Vec3 {
        self.player
            .entity()
            .delta_movement(self.host_ref())
            .map(|[x, y, z]| Vec3::new(x, y, z))
            .unwrap_or_default()
    }

    fn set_velocity(&mut self, v: Vec3) {
        let entity = self.player.entity();
        let _ = entity.set_delta_movement(&mut *self.host, [v.x, v.y, v.z]);
        let _ = entity.sync_velocity(&mut *self.host);
    }

    fn is_sneaking(&self) -> bool {
        self.player
            .entity()
            .is_crouching(self.host_ref())
            .unwrap_or(false)
    }

    fn set_sneaking(&mut self, sneaking: bool) {
        let _ = sneaking;
    }

    fn eye_location(&self) -> Location {
        let host = self.host_ref();
        let world = world_id_for(
            self.player
                .level(host)
                .map(|level| level.dimension_id())
                .unwrap_or("minecraft:overworld"),
        );
        let entity = self.player.entity();
        let [x, y, z] = entity.eye_position(host).unwrap_or([0.0; 3]);
        let [yaw, pitch] = entity.rotation(host).unwrap_or([0.0; 2]);
        Location::new(world, x, y, z, yaw, pitch)
    }

    fn is_vanished(&self) -> bool {
        self.player.hidden(self.host_ref()).ok().flatten().is_some()
    }

    fn set_vanished(&mut self, vanished: bool) {
        let _ = self
            .player
            .hide(&mut *self.host, if vanished { Some(0) } else { None });
    }

    fn ip_address(&self) -> Option<&str> {
        self.player.address(self.host_ref())
    }

    fn perform_command(&mut self, cmd: &str) -> SdkResult<bool> {
        let _ = cmd;
        Err(SdkError::Unsupported(
            "commands from the bridge are not supported".to_owned(),
        ))
    }

    fn send_action_bar(&mut self, msg: &Component) {
        let text = Text::literal(msg.to_plain_text());
        let _ = self.player.action_bar(&mut *self.host, text);
    }

    fn send_title(&mut self, title: &Title) {
        let _ = title;
    }
}
