//! Native mod API hook entry points delegating to events and commands.

use mod_api::{Flow, Hooks, HostSide, ServerHost};

use crate::runtime::BridgeMod;
use crate::{commands, events};

macro_rules! dispatch_server_event {
    ($self:expr, $host:expr, $ctx:ident, $($path:ident)::+ ( $($args:tt)* )) => {{
        let _ = $self.dispatch_hook_non_deferrable(
            $host,
            stringify!($($path)::+),
            "bridge",
            |$ctx| $($path)::+($($args)*),
        );
    }};
    ($self:expr, $host:expr, $ctx:ident, $body:expr) => {{
        let _ = $self.dispatch_hook_non_deferrable(
            $host,
            "bridge_hook",
            "bridge",
            |$ctx| $body,
        );
    }};
}

macro_rules! dispatch_shared_event {
    ($self:expr, $host:expr, $ctx:ident, $($path:ident)::+ ( $($args:tt)* )) => {{
        let _ = $self.dispatch_shared_hook_non_deferrable(
            $host,
            stringify!($($path)::+),
            "bridge",
            |$ctx| $($path)::+($($args)*),
        );
    }};
    ($self:expr, $host:expr, $ctx:ident, $body:expr) => {{
        let _ = $self.dispatch_shared_hook_non_deferrable(
            $host,
            "bridge_hook",
            "bridge",
            |$ctx| $body,
        );
    }};
}

macro_rules! dispatch_level_event {
    ($self:expr, $level:expr, $ctx:ident, $($path:ident)::+ ( $($args:tt)* )) => {{
        let _ = $self.dispatch_level_hook_non_deferrable(
            $level,
            stringify!($($path)::+),
            "bridge",
            |$ctx| $($path)::+($($args)*),
        );
    }};
    ($self:expr, $level:expr, $ctx:ident, $body:expr) => {{
        let _ = $self.dispatch_level_hook_non_deferrable(
            $level,
            "bridge_hook",
            "bridge",
            |$ctx| $body,
        );
    }};
}

fn flow_for(cancelled: bool) -> Flow {
    if cancelled {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

#[mod_api::sunrise_mod]
impl Hooks for BridgeMod {
    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerTickEvent<'_>) {
        let tick_end = matches!(&event.phase, mod_api::ServerTickPhase::ServerTickEnd { .. });
        let _ = self.dispatch_hook(
            host,
            "server_tick",
            "bridge",
            |ctx| events::on_server_tick_phase(ctx, tick_end),
            move || Box::new(move |ctx| events::on_server_tick_phase(ctx, tick_end)),
        );
    }

    fn server_started(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerStartedEvent) {
        dispatch_server_event!(self, host, ctx, events::on_server_started(ctx, event));
    }

    fn server_stopping(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut mod_api::ServerStoppingEvent,
    ) {
        let _ = self.dispatch_hook(
            host,
            "server_stopping",
            "bridge",
            events::on_server_stopping,
            || Box::new(events::on_server_stopping),
        );
    }

    fn server_stopped(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerStoppedEvent) {
        dispatch_server_event!(self, host, ctx, events::on_server_stopped(ctx, event));
    }

    fn world_saved(&self, host: &mut dyn ServerHost, event: &mut mod_api::WorldSavedEvent) {
        let wait = event.wait;
        if wait {
            self.signal_world_saved();
            if crate::runtime::owned_state_depth() > 0 {
                return;
            }
        }
        dispatch_server_event!(self, host, ctx, events::on_world_saved(ctx, event));
    }

    fn living_knockback(
        &self,
        level: &mut dyn mod_api::LevelRandomHost,
        event: &mut mod_api::LivingKnockbackEvent<'_>,
    ) -> Flow {
        let level: &dyn mod_api::LevelHost = &*level;
        dispatch_level_event!(
            self,
            level,
            ctx,
            events::combat::on_living_knockback(ctx, event)
        );
        flow_for(event.cancelled)
    }

    fn explosion_knockback(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ExplosionKnockbackEvent<'_>,
    ) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::combat::on_explosion_knockback(ctx, event)
        );
    }

    fn player_velocity(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerVelocityEvent<'_>,
    ) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::combat::on_player_velocity(ctx, event)
        );
    }

    fn critical_hit(&self, host: HostSide, event: &mut mod_api::CriticalHitEvent<'_>) {
        if let HostSide::Server(host) = host {
            dispatch_server_event!(self, host, ctx, events::combat::on_critical_hit(ctx, event));
        }
    }

    fn sweep_attack(&self, host: HostSide, event: &mut mod_api::SweepAttackEvent<'_>) -> Flow {
        if let HostSide::Server(host) = host {
            dispatch_server_event!(self, host, ctx, events::combat::on_sweep_attack(ctx, event));
        }
        flow_for(event.cancelled)
    }

    fn permissions_changed(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PermissionsChangedEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(self, host, ctx, events::on_permissions_changed(ctx, event));
        flow_for(event.cancelled)
    }

    fn register_commands(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        dispatch_server_event!(self, host, ctx, commands::register_commands(ctx, event));
    }

    fn player_login(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoginEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(self, host, ctx, events::on_player_login(ctx, event));
        flow_for(event.cancelled)
    }

    fn player_logged_in(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedInEvent<'_>,
    ) {
        dispatch_server_event!(self, host, ctx, events::on_player_logged_in(ctx, event));
    }

    fn player_logged_out(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedOutEvent<'_>,
    ) {
        dispatch_server_event!(self, host, ctx, events::on_player_logged_out(ctx, event));
    }

    fn player_kicked(&self, host: &mut dyn ServerHost, event: &mut mod_api::PlayerKickedEvent<'_>) {
        dispatch_server_event!(self, host, ctx, events::on_player_kicked(ctx, event));
    }

    fn server_chat(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ServerChatEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(self, host, ctx, events::on_server_chat(ctx, event));
        flow_for(event.cancelled)
    }

    fn player_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerCommandEvent<'_, '_>,
    ) -> Flow {
        dispatch_server_event!(self, host, ctx, events::on_player_command(ctx, event));
        flow_for(event.cancelled)
    }

    fn player_move(&self, host: &mut dyn ServerHost, event: &mut mod_api::PlayerMoveEvent) -> Flow {
        dispatch_server_event!(self, host, ctx, events::on_player_move(ctx, event));
        flow_for(event.cancelled)
    }

    fn player_teleported(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerTeleportedEvent<'_>,
    ) {
        dispatch_server_event!(self, host, ctx, events::on_player_teleported(ctx, event));
    }

    fn player_respawned(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerRespawnedEvent<'_>,
    ) {
        dispatch_server_event!(self, host, ctx, events::on_player_respawned(ctx, event));
    }

    fn player_game_mode_changed(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerGameModeChangedEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::on_player_game_mode_changed(ctx, event)
        );
        flow_for(event.cancelled)
    }

    fn break_block(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::BreakBlockEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(self, host, ctx, events::block::on_break_block(ctx, event));
        flow_for(event.cancelled)
    }

    fn entity_place(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityPlaceEvent,
    ) -> Flow {
        dispatch_server_event!(self, host, ctx, events::block::on_entity_place(ctx, event));
        flow_for(event.cancelled)
    }

    fn explosion_start(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ExplosionStartEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(
            self,
            host,
            ctx,
            if event.explosion.source.is_some() {
                events::entity::on_explosion_start(ctx, event);
            } else {
                events::block::on_explosion_start(ctx, event);
            }
        );
        flow_for(event.cancelled)
    }

    fn explosion_detonate(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ExplosionDetonateEvent<'_>,
    ) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::block::on_explosion_detonate(ctx, event)
        );
    }

    fn sign_changed(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::SignChangedEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(self, host, ctx, events::block::on_sign_changed(ctx, event));
        flow_for(event.cancelled)
    }

    fn block_dispense_armor(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::BlockDispenseArmorEvent<'_>,
    ) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::block::on_block_dispense_armor(ctx, event)
        );
    }

    fn block_failed_dispense(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::BlockFailedDispenseEvent<'_>,
    ) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::block::on_block_failed_dispense(ctx, event)
        );
    }

    fn block_burn(
        &self,
        level: &dyn mod_api::LevelHost,
        event: &mut mod_api::BlockBurnEvent,
    ) -> Flow {
        dispatch_level_event!(
            self,
            level,
            ctx,
            events::block::on_block_burn(ctx, level, event)
        );
        flow_for(event.cancelled)
    }

    fn block_ignite(
        &self,
        level: &dyn mod_api::LevelHost,
        event: &mut mod_api::BlockIgniteEvent<'_>,
    ) -> Flow {
        dispatch_level_event!(
            self,
            level,
            ctx,
            events::block::on_block_ignite(ctx, level, event)
        );
        flow_for(event.cancelled)
    }

    fn block_grow_feature(
        &self,
        level: &mut dyn mod_api::LevelRandomHost,
        event: &mut mod_api::BlockGrowFeatureEvent<'_>,
    ) -> Flow {
        let level: &dyn mod_api::LevelHost = &*level;
        dispatch_level_event!(
            self,
            level,
            ctx,
            events::block::on_block_grow_feature(ctx, level, event)
        );
        flow_for(event.cancelled)
    }

    fn block_spread(
        &self,
        level: &dyn mod_api::LevelHost,
        event: &mut mod_api::BlockSpreadEvent<'_>,
    ) -> Flow {
        dispatch_level_event!(
            self,
            level,
            ctx,
            events::block::on_block_spread(ctx, level, event)
        );
        flow_for(event.cancelled)
    }

    fn block_fade(
        &self,
        level: &dyn mod_api::LevelHost,
        event: &mut mod_api::BlockFadeEvent,
    ) -> Flow {
        dispatch_level_event!(
            self,
            level,
            ctx,
            events::block::on_block_fade(ctx, level, event)
        );
        flow_for(event.cancelled)
    }

    fn block_form(
        &self,
        level: &dyn mod_api::LevelHost,
        event: &mut mod_api::BlockFormEvent,
    ) -> Flow {
        dispatch_level_event!(
            self,
            level,
            ctx,
            events::block::on_block_form(ctx, level, event)
        );
        flow_for(event.cancelled)
    }

    fn piston_pre(
        &self,
        level: &dyn mod_api::LevelHost,
        event: &mut mod_api::PistonPreEvent<'_>,
    ) -> Flow {
        dispatch_level_event!(
            self,
            level,
            ctx,
            events::block::on_piston_pre(ctx, level, event)
        );
        flow_for(event.cancelled)
    }

    fn piston_post(
        &self,
        level: &dyn mod_api::LevelHost,
        event: &mut mod_api::PistonPostEvent<'_>,
    ) {
        dispatch_level_event!(
            self,
            level,
            ctx,
            events::block::on_piston_post(ctx, level, event)
        );
    }

    fn leaves_decay(
        &self,
        level: &dyn mod_api::LevelHost,
        event: &mut mod_api::LeavesDecayEvent,
    ) -> Flow {
        dispatch_level_event!(
            self,
            level,
            ctx,
            events::block::on_leaves_decay(ctx, level, event)
        );
        flow_for(event.cancelled)
    }

    fn fluid_place_block(
        &self,
        level: &dyn mod_api::LevelHost,
        event: &mut mod_api::FluidPlaceBlockEvent<'_>,
    ) -> Flow {
        dispatch_level_event!(
            self,
            level,
            ctx,
            events::block::on_fluid_place_block(ctx, level, event)
        );
        flow_for(event.cancelled)
    }

    fn entity_join_level(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityJoinLevelEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::entity::on_entity_join_level(ctx, event)
        );
        flow_for(event.cancelled)
    }

    fn finalize_spawn(
        &self,
        host: &dyn mod_api::Host,
        event: &mut mod_api::FinalizeSpawnEvent<'_>,
    ) -> Flow {
        dispatch_shared_event!(
            self,
            host,
            ctx,
            events::entity::on_finalize_spawn(ctx, event)
        );
        flow_for(event.cancelled || event.spawn_cancelled)
    }

    fn living_death(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::LivingDeathEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(self, host, ctx, events::entity::on_living_death(ctx, event));
        flow_for(event.cancelled)
    }

    fn living_incoming_damage(
        &self,
        level: &mut dyn mod_api::HitHost,
        event: &mut mod_api::LivingIncomingDamageEvent<'_>,
    ) -> Flow {
        let level: &dyn mod_api::LevelHost = &*level;
        dispatch_level_event!(
            self,
            level,
            ctx,
            events::entity::on_living_incoming_damage(ctx, event)
        );
        flow_for(event.cancelled)
    }

    fn living_damage_pre(
        &self,
        level: &mut dyn mod_api::HitHost,
        event: &mut mod_api::LivingDamagePreEvent<'_>,
    ) {
        let level: &dyn mod_api::LevelHost = &*level;
        dispatch_level_event!(
            self,
            level,
            ctx,
            events::entity::on_living_damage_pre(ctx, event)
        );
    }

    fn living_change_target(
        &self,
        host: &dyn mod_api::Host,
        event: &mut mod_api::LivingChangeTargetEvent<'_>,
    ) -> Flow {
        dispatch_shared_event!(
            self,
            host,
            ctx,
            events::entity::on_living_change_target(ctx, event)
        );
        flow_for(event.cancelled)
    }

    fn entity_teleport(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityTeleportEvent<'_>,
    ) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::entity::on_entity_teleport(ctx, event)
        );
    }

    fn item_picked_up(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ItemPickedUpEvent<'_>,
    ) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::entity::on_item_picked_up(ctx, event)
        );
    }

    fn projectile_impact(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ProjectileImpactEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::entity::on_projectile_impact(ctx, event)
        );
        flow_for(event.cancelled)
    }

    fn food_level_changed(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::FoodLevelChangedEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::entity::on_food_level_changed(ctx, event)
        );
        flow_for(event.cancelled)
    }

    fn container_opened(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ContainerOpenedEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::inventory::on_container_opened(ctx, event)
        );
        flow_for(event.cancelled)
    }

    fn player_container_open(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerContainerOpenEvent<'_>,
    ) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::inventory::on_player_container_open(ctx, event)
        );
    }

    fn player_container_close(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerContainerCloseEvent<'_>,
    ) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::inventory::on_player_container_close(ctx, event)
        );
    }

    fn inventory_move_item(
        &self,
        host: &dyn mod_api::Host,
        event: &mut mod_api::InventoryMoveItemEvent<'_>,
    ) -> Flow {
        dispatch_shared_event!(
            self,
            host,
            ctx,
            events::inventory::on_inventory_move_item(ctx, event)
        );
        flow_for(event.cancelled)
    }

    fn prepare_item_craft(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PrepareItemCraftEvent<'_>,
    ) -> Option<mod_api::ItemStack> {
        self.dispatch_hook_non_deferrable(host, "prepare_item_craft", "bridge", |ctx| {
            events::inventory::on_prepare_item_craft(ctx, event)
        })
        .and_then(Result::ok)
        .flatten()
    }

    fn item_crafted(&self, host: &mut dyn ServerHost, event: &mut mod_api::ItemCraftedEvent<'_>) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::inventory::on_item_crafted(ctx, event)
        );
    }

    fn anvil_update(&self, host: HostSide, event: &mut mod_api::AnvilUpdateEvent<'_>) -> Flow {
        if let HostSide::Server(host) = host {
            dispatch_server_event!(
                self,
                host,
                ctx,
                events::inventory::on_anvil_update(ctx, event)
            );
        }
        flow_for(event.cancelled)
    }

    fn furnace_smelt(&self, host: &mut dyn ServerHost, event: &mut mod_api::FurnaceSmeltEvent<'_>) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::inventory::on_furnace_smelt(ctx, event)
        );
    }

    fn prepare_item_enchant(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PrepareItemEnchantEvent<'_>,
    ) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::inventory::on_prepare_item_enchant(ctx, event)
        );
    }

    fn player_enchant_item(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerEnchantItemEvent<'_>,
    ) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::inventory::on_player_enchant_item(ctx, event)
        );
    }

    fn enchant_item(&self, host: &mut dyn ServerHost, event: &mut mod_api::EnchantItemEvent<'_>) {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::inventory::on_enchant_item(ctx, event)
        );
    }

    fn right_click_block(
        &self,
        host: HostSide,
        event: &mut mod_api::RightClickBlockEvent<'_>,
    ) -> Flow {
        if let HostSide::Server(host) = host {
            dispatch_server_event!(
                self,
                host,
                ctx,
                events::inventory::on_right_click_block(ctx, event)
            );
        }
        flow_for(event.cancelled)
    }

    fn right_click_item(
        &self,
        host: HostSide,
        event: &mut mod_api::RightClickItemEvent<'_>,
    ) -> Flow {
        if let HostSide::Server(host) = host {
            dispatch_server_event!(
                self,
                host,
                ctx,
                events::inventory::on_right_click_item(ctx, event)
            );
        }
        flow_for(event.cancelled)
    }

    fn left_click_block(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::LeftClickBlockEvent,
    ) -> Flow {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::inventory::on_left_click_block(ctx, event)
        );
        flow_for(event.cancelled)
    }

    fn entity_interact_specific(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityInteractSpecificEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::inventory::on_entity_interact_specific(ctx, event)
        );
        flow_for(event.cancelled)
    }

    fn entity_interact(
        &self,
        host: HostSide,
        event: &mut mod_api::EntityInteractEvent<'_>,
    ) -> Option<mod_api::InteractionResult> {
        if let HostSide::Server(host) = host {
            return self
                .dispatch_hook_non_deferrable(host, "entity_interact", "bridge", |ctx| {
                    events::inventory::on_entity_interact(ctx, event)
                })
                .and_then(Result::ok)
                .flatten();
        }
        None
    }

    fn level_tick_pre(&self, host: HostSide, event: &mut mod_api::LevelTickPreEvent) {
        if let HostSide::Server(host) = host {
            dispatch_server_event!(
                self,
                host,
                ctx,
                events::world::on_level_tick_pre(ctx, event)
            );
        }
    }

    fn level_tick_post(&self, host: HostSide, event: &mut mod_api::LevelTickPostEvent) {
        if let HostSide::Server(host) = host {
            dispatch_server_event!(
                self,
                host,
                ctx,
                events::world::on_level_tick_post(ctx, event)
            );
        }
    }

    fn level_load(&self, host: &mut dyn ServerHost, event: &mut mod_api::LevelLoadEvent<'_>) {
        dispatch_server_event!(self, host, ctx, events::world::on_level_load(ctx, event));
    }

    fn level_save(&self, host: &mut dyn ServerHost, event: &mut mod_api::LevelSaveEvent<'_>) {
        dispatch_server_event!(self, host, ctx, events::world::on_level_save(ctx, event));
    }

    fn level_unload(&self, host: &mut dyn ServerHost, event: &mut mod_api::LevelUnloadEvent<'_>) {
        dispatch_server_event!(self, host, ctx, events::world::on_level_unload(ctx, event));
    }

    fn chunk_load(&self, host: &mut dyn ServerHost, event: &mut mod_api::ChunkLoadEvent<'_>) {
        dispatch_server_event!(self, host, ctx, events::world::on_chunk_load(ctx, event));
    }

    fn chunk_unload(&self, host: &mut dyn ServerHost, event: &mut mod_api::ChunkUnloadEvent<'_>) {
        dispatch_server_event!(self, host, ctx, events::world::on_chunk_unload(ctx, event));
    }

    fn weather_change(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::WeatherChangeEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::world::on_weather_change(ctx, event)
        );
        flow_for(event.cancelled)
    }

    fn lightning_strike(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::LightningStrikeEvent<'_>,
    ) -> Flow {
        dispatch_server_event!(
            self,
            host,
            ctx,
            events::world::on_lightning_strike(ctx, event)
        );
        flow_for(event.cancelled)
    }

    fn portal_create(&self, host: &mut dyn ServerHost, event: &mut mod_api::PortalCreateEvent<'_>) {
        dispatch_server_event!(self, host, ctx, events::world::on_portal_create(ctx, event));
    }

    fn spawn_change(&self, host: &mut dyn ServerHost, event: &mut mod_api::SpawnChangeEvent<'_>) {
        dispatch_server_event!(self, host, ctx, events::world::on_spawn_change(ctx, event));
    }
}
