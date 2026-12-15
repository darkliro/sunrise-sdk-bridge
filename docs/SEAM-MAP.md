# Sunrise Mod API -> Plugin SDK seam map

| Sunrise seam (`file:line`) | SDK trait / type | Status | Notes |
| --- | --- | --- | --- |
| `sunrise-mod-api/src/lib.rs:14` `Hooks` facade | `Plugin` + `PluginContext` | Supported | `BridgeMod` implements `Hooks`; SDK plugins run through `PluginManager`. |
| `hooks/server_tick.rs:13` `server_tick` | `Scheduler` (`TestScheduler`) | Supported | Tick phases drive the base scheduler; no per-tick SDK trait exists. |
| `hooks/register_commands.rs:44` `register_commands` | `CommandDispatcher` | Supported | Each `CommandRegistration` descriptor is adapted into a `CommandSpec`. |
| `hooks/player_logged_in.rs:15` `player_logged_in` | `EventBus` + `PlayerJoinEvent` | Supported | Join notification is republished on the SDK event bus. |
| `hooks/server_stopping.rs:24` `server_stopping` | `PluginManager` shutdown | Supported | Guarded by plugin panic isolation; SDK has no dedicated stopping event. |
| `command/types.rs:8` `CommandExecutor` | `CommandHandler` | Supported | Host borrow is scoped through `ActiveBridgeContext`. |
| `command/types.rs:16` `CommandRegistration` | `CommandSpec` | Supported | Registration split into descriptor + process-local executor. |
| `command/types.rs:106` `Command` | `CommandSpec` | Supported | Usage/argument kinds map onto SDK `ArgSpec`. |
| `world/types.rs:1622` `ServerTickPhase` | `Scheduler` tick | Supported | Start/end phases advance the scheduler tick counter. |
| `world/types.rs:1642` `LifecycleContext` | `ServerContext` | Partial | Authority/epoch/tick carried as bridge metadata only. |
| `entity/types.rs:209` `EntityRef` | `EntityRef` / `Entity` | Supported | Handle identity is preserved across the bridge. |
| `entity/types.rs:1283` `PlayerRef` | `Player` / `PlayerRef` | Supported | Player join and messaging route through SDK player handles. |
| `world/types.rs:326` `LevelRef` | `World` | Supported | Level handle resolves to the host world view. |
| `world/types.rs` `LevelRef::set_block` / `set_clock_time` / `set_weather` / `set_game_rule` / border writes | `World` setters | Supported | Forwarded to `ServerHost` level handle writes; refused writes surface as `SdkError::Unsupported`. |
| `world/level_rules.rs` difficulty write | `World::set_difficulty` | Unsupported | `sunrise-mod-api` exposes difficulty reads only and the SDK setter returns `()`, so the bridge is a no-op. |
| `world/level_entities.rs:86` `level_visit_entities_in` | `World::entities_in_box` | Unsupported | Bridge returns empty snapshots; spatial entity snapshot query is not wired. |
| `world/level_entities.rs:148` `level_ray_trace_entities` | `World::ray_trace` / `ray_trace_blocks` | Unsupported | Bridge returns `None`; ray-trace queries are not wired. |
| `world/block_entities.rs` `block_entity_data` | `World::with_block_entity` | Unsupported | Bridge returns `false`; block-entity PDC bridge is not wired. |
| `world/level_spawning.rs` / `level_effects.rs` spawn, drop, explosion, lightning | `World::spawn_entity` / `drop_item` / `create_explosion` / `strike_lightning` | Unsupported | SDK methods return typed `SdkError::Unsupported`; no bridge adapters are installed. |
| `entity/entity_physics.rs:77` `entity_set_delta_movement` | `Entity::set_velocity` | Supported | Velocity writes forward to the entity handle and map refused writes to `SdkError::Unsupported`. |
| `entity/mobs.rs` `mob_no_ai` / `mob_set_no_ai` | `LivingEntity::ai_enabled` / `set_ai_enabled` | Supported | Mob AI flag is read and written through the live `MobRef`. |
| `entity/entity_damage.rs:121` `entity_hurt` | `LivingEntity::damage` | Unsupported | Bridge returns typed `SdkError::Unsupported`; no generic damage-type mapping is provided. |
| `player/player_session.rs:182` `player_set_nickname` | `Player::set_player_list_name` | Supported | Nickname write forwards to the player handle and caches only accepted names. |
| `player/player_physics.rs` `entity_set_delta_movement` + `entity_sync_velocity` | `Player::set_velocity` | Supported | Velocity is written and synced through the player entity handle. |
| `player/player_modes.rs` operator and sneaking writes | `Player::set_op` / `set_sneaking` | Unsupported | `sunrise-mod-api` exposes permission reads only and has no sneaking setter; unit-returning SDK setters remain no-ops. |
| `player/player_messages.rs` title / resource pack / menu writes | `Player::send_title` / `send_resource_pack` / `open_inventory` / `close_inventory` | Unsupported | No title, resource-pack or inventory-menu bridge exists; `open_inventory` returns typed `SdkError::Unsupported`, the rest are no-ops. |
| `player/player_messages.rs` / `player_session.rs` | `Player::perform_command` / `set_op` / `locale` | Partial | Commands return typed `SdkError::Unsupported`; locale is fixed to `en_us`; operator writes are refused by the API. |
| `living/living.rs` effects and attributes | `Player::potion_effects` / `attribute` / `attribute_mut` | Partial | Potion effects are cached locally in the view; live effect writes and attribute instances are not bridged. |
| `player/player_inventory.rs` / `level_blocks.rs` | `Player::inventory` / `ender_chest` | Partial | Inventories are local view state; no live container adapter is installed. |
| `sunrise-mod-api/src/lib.rs:41` `Host` side split | `PluginHost` / `Server` | None | SDK has no compile-time client/server host split; bridge only exposes server side. |
| `command/types.rs:30` client command executor | `CommandDispatcher` | None | Bridge is server-side (`side = "server"`); client executors are out of scope. |
| `built.rs:239` borrowed call-scoped views | SDK snapshot types | None | Borrowed native views cannot escape the callback; no SDK equivalent. |
