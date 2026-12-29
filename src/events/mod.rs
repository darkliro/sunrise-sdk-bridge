//! Native event hook adapters split by event family.

pub mod block;
pub mod combat;
pub mod entity;
pub mod inventory;
pub mod player;
pub mod server;
pub mod world;

pub use block::{
    on_block_burn, on_block_dispense_armor, on_block_fade, on_block_failed_dispense, on_block_form,
    on_block_grow_feature, on_block_ignite, on_block_spread, on_break_block, on_entity_place,
    on_explosion_detonate, on_fluid_place_block, on_leaves_decay, on_piston_post, on_piston_pre,
    on_sign_changed,
};
pub use combat::{
    dispatch_projectile_launch, on_critical_hit, on_explosion_knockback, on_living_knockback,
    on_player_velocity, on_projectile_launch, on_sweep_attack,
};
pub use entity::{
    on_entity_join_level, on_entity_teleport, on_finalize_spawn, on_food_level_changed,
    on_item_picked_up, on_living_change_target, on_living_damage_pre, on_living_death,
    on_living_incoming_damage, on_projectile_impact,
};
pub use inventory::{
    on_anvil_update, on_container_opened, on_dropped_by_player, on_enchant_item,
    on_entity_interact, on_entity_interact_specific, on_furnace_smelt, on_inventory_move_item,
    on_item_crafted, on_left_click_block, on_menu_clicked, on_player_container_close,
    on_player_container_open, on_player_enchant_item, on_prepare_item_craft,
    on_prepare_item_enchant, on_right_click_block, on_right_click_item,
};
pub use player::{
    on_player_command, on_player_game_mode_changed, on_player_kicked, on_player_logged_in,
    on_player_logged_out, on_player_login, on_player_move, on_player_respawned,
    on_player_teleported, on_server_chat,
};
pub use server::{
    on_console_line, on_permissions_changed, on_server_started, on_server_stopped,
    on_server_stopping, on_server_tick, on_server_tick_phase,
};
pub use world::{
    on_chunk_load, on_chunk_unload, on_level_load, on_level_save, on_level_unload,
    on_lightning_strike, on_portal_create, on_spawn_change, on_weather_change, on_world_saved,
};
