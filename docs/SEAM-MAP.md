# Sunrise Mod API -> Plugin SDK seam map

This map reflects the **current** `sunrise-sdk-bridge` implementation. It separates what `ActiveBridgeContext` (`src/host.rs`) actually wires from what still returns `None`/`false`/`Unsupported` or is only implemented behind an unwired view. The SDK's `LiveServerHost` implements the full 11-capability contract (used by `sim --host live`); the bridge mod is a narrower integration today.

## What `ActiveBridgeContext` actually wires

| Native seam (`file:line`) | SDK surface | Status | Actual behavior |
| --- | --- | --- | --- |
| `src/lib.rs:150` `Hooks for BridgeMod` | `PluginManager` lifecycle | Supported | Only four native hooks are implemented: `server_tick`, `register_commands`, `player_logged_in`, and `server_stopping`. |
| `src/lib.rs:151` `server_tick` -> `src/events.rs:29` | Plugin boot + `Scheduler` (`TestScheduler`) | Supported | First `server_tick` sets `booted` and calls `enable_all`; `ServerTickEnd` advances `TestScheduler`. No per-tick SDK event is emitted, and `tick_phase()` always reports `Idle`. |
| `src/lib.rs:157` `register_commands` -> `src/commands.rs:306` | `CommandDispatcher` / `CommandSpec` | Supported | Bidirectional adapter: native `CommandRegistration` entries become SDK `CommandSpec` handlers, and SDK registrations are exported back into the event command list. Panic-isolated executors. |
| `src/lib.rs:168` `player_logged_in` -> `src/events.rs:22` | `EventBus` + `PlayerJoinEvent` | Supported | Dispatches `PlayerJoinEvent { player, join_message: None }` on the local event bus. |
| `src/lib.rs:178` `server_stopping` -> `src/events.rs:46` | Plugin shutdown | Supported | Dispatches `PluginDisableEvent` and disables each enabled plugin with panic isolation. |
| `src/host.rs:254` `ServerContext for ActiveBridgeContext` | Host services | Partial | Local in-process state only: `event_bus`, `services`, `scoreboard`, `recipes`, `bans`, `whitelist`, `operators`, `feedback` (`RecordingFeedbackSink`), `logger` (`RecordingLogger`), `permissions` (`DenyAll`), and `data_dir` (default `plugins`, configurable via `BridgeMod::with_data_dir`). `is_primary_thread()` is hardcoded `true`. |
| `src/host.rs:359` `config()` | `ConfigStore` | Partial | Backed by `MemoryConfigStore`; reads/writes are in-memory only and are not persisted to disk. |
| `src/host.rs:407` `register_command*()` | `CommandDispatcher` | Supported | Registers SDK commands and completers into the local dispatcher; command dispatch works through `ActiveBridgeContext`. |
| `src/host.rs:432` `event_bus*()` | `EventBus` | Supported | Local event bus used for bridge-dispatched events and plugin subscriptions. |
| `src/host.rs:379` `services*()`, `387` `scoreboard*()`, `428` `recipes_mut()`, `395`-`403` admin lists | Service/scoreboard/recipe/admin registries | Partial | Stored only in the bridge's in-process `AuxState`; no native server state is read or mirrored. |
| `src/host.rs:489` `PluginHost` teardown | Task cancellation | Partial | `cancel_plugin_tasks` cancels tasks on the local `TestScheduler`; Folia task cancellation returns `0`. |

## What is still stubbed or unavailable

| SDK surface | Current implementation | Status | Notes |
| --- | --- | --- | --- |
| `ServerContext::batch_host`, `chunk_world_host`, `display_host`, `inventory_tx_host`, `network_host`, `custom_entity_host`, `effect_host`, `hologram_host` (`src/host.rs:267`-`304`) | Explicit `None` | Stubbed | Optional capability hosts are not wired to `sunrise-mod-api`; plugins must keep the graceful `None` fallback. |
| `advancement_host`, `loot_host`, `enchantment_host` (8.1 additive accessors) | Default `None` | Stubbed | No bridge adapters exist for the additive 8.1 capabilities. |
| `ServerContext::with_world` (`src/host.rs:255`) and `with_container_world` (`src/host.rs:259`) | Return `false` | Stubbed | No level lookup is held by `ActiveBridgeContext`; `WorldView` is never constructed from the bridge context. |
| `ServerContext::with_player` (`src/host.rs:325`) and player lookup methods (`player_by_entity`, `player_by_name`, `online_player_ids`, `offline_player*`) | Return `false` / `None` / empty `Vec` | Stubbed | Online/offline player discovery and `PlayerView` wiring are absent; `online_players()` and `world_ids()` are empty. |
| `ServerContext::broadcast` (`src/host.rs:345`) | No-op | Stubbed | Messages are not forwarded to native server broadcast. |
| Folia schedulers: `global_scheduler_mut`, `region_scheduler_mut`, `entity_scheduler_mut`, `async_scheduler_mut` (`src/host.rs:440`-`466`) | `UnavailableFoliaScheduler` (`src/host.rs:77`) | Unsupported | Every `run*`/`cancel` method returns `Err(SdkError::Schedule(ScheduleError::Unsupported))`; `FoliaHost::cancel_plugin` returns `0`. The base `TestScheduler` still advances on `ServerTickEnd`. |
| `ServerContext::tick_phase` (`src/host.rs:313`) | Always `TickPhase::Idle` | Partial | The native `ServerTickEvent` phase is not reflected back to SDK plugins. |
| `ServerContext::scheduler_mut` | `TestScheduler` | Supported (test scheduler) | Tick counter advances from native `server_tick`; not a real Folia/region scheduler. |

## Views present in `src/world.rs` but not reachable through `ActiveBridgeContext`

`WorldView` (`src/world.rs:142`) and `PlayerView` (`src/world.rs:642`) implement large parts of the SDK `World`/`Entity`/`LivingEntity`/`Player` traits over native `LevelRef`/`PlayerRef` handles, but `ActiveBridgeContext` never constructs or exposes them (`with_world` / `with_player` return `false`). Within those views:

- Block reads/writes, level time/weather/game rules/border, entity handles, mob AI, player messaging/game mode/abilities, and player list names partially map to native handles, with refused writes mapped to `SdkError::Unsupported`.
- Still stubbed inside the views: `entities_in_box` returns empty, `ray_trace*` returns `None`, `with_block_entity` returns `false`, `spawn_entity`/`drop_item`/`create_explosion`/`strike_lightning` return typed `SdkError::Unsupported`, `set_difficulty` is a no-op, `LivingEntity::damage` is unsupported, and `open_inventory` is unsupported.
- Inventories (`inventory` / `ender_chest`), potion effects, PDC, and some player state are local view caches rather than live container/server adapters.
- These views are exercised by unit tests in `src/world.rs` only; plugin code running through the bridge cannot reach them until `with_world`/`with_player` are wired.

## Capability parity summary

`sunrise-plugin compat` / MCP `compat_matrix` report every capability as `live_server_host: "supported"` and `sunrise_sdk_bridge: "bridge-gap"`. `sunrise-plugin sim --host live` exercises the full SDK `LiveServerHost`; `sim --host bridge-strict` fails when a plugin requires an optional capability that `ActiveBridgeContext` returns `None` for, exposing the real bridge gap rather than hiding it.

## Out of scope / not bridged

- SDK has no compile-time client/server `Host` split; the bridge exposes only `side = "server"`.
- Client command executors are out of scope (`side = "server"`).
- Borrowed native call-scoped views cannot escape the callback; SDK snapshot/owned types are used instead.
- Plugin registration is compile-time through `sunrise-mod-api`; there is no dynamic runtime `.smod` loader.
