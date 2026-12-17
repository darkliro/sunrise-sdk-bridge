# Sunrise Mod API -> Plugin SDK seam map

This map reflects the current `sunrise-sdk-bridge` implementation on `feat/bridge-runtime-8317`. The bridge mod implements **67 native `Hooks` methods** across **6 event domains** and wires all **11 SDK capability hosts** on `ActiveBridgeContext`. The SDK's `LiveServerHost` still backs `sim --host live`; the bridge hosts are wired adapters around the SDK reference engines and native host seams.

## Native hooks (`src/hooks.rs`, 6 domains)

| Domain (`src/events/`) | Native hook families | SDK events / behavior |
| --- | --- | --- |
| `player` | `player_login`, `player_logged_in`, `player_logged_out`, `player_kicked`, `server_chat`, `player_command`, `player_move`, `player_teleported`, `player_respawned`, `player_game_mode_changed`, `permissions_changed` | Login/quit/join/kick/chat/command/move/teleport/respawn/gamemode events plus `PermissionsChangedEvent` syncing native op level into `BridgePermissionProvider` and the operator list. |
| `server` | `server_tick`, `server_started`, `server_stopping`, `register_commands`, `permissions_changed` | First tick boots/enables plugins; tick start/end advances the base scheduler and `BridgeFoliaScheduler`, ticks/flushes batch, effect, display, hologram, and feedback buffers, and updates tick phase; start dispatches `ServerLoadEvent`; stop disables plugins with panic isolation; commands are exported bidirectionally. |
| `block` | `break_block`, `entity_place`, `explosion_start` (non-entity), `explosion_detonate`, `sign_changed`, `block_dispense_armor`, `block_failed_dispense`, `block_burn`, `block_ignite`, `block_grow_feature`, `block_spread`, `block_fade`, `block_form`, `piston_pre`, `piston_post`, `leaves_decay`, `fluid_place_block` | Block/explosion/piston/fluid events with SDK cancellation mapped back to native `Flow`. |
| `entity` | `entity_join_level`, `finalize_spawn`, `living_death`, `living_incoming_damage`, `living_damage_pre`, `living_change_target`, `entity_teleport`, `item_picked_up`, `projectile_impact`, `food_level_changed`, `explosion_start` (entity source), `entity_interact`, `entity_interact_specific` | Entity lifecycle, damage, targeting, interaction, projectile, pickup, and food events. |
| `inventory` | `container_opened`, `player_container_open`, `player_container_close`, `inventory_move_item`, `prepare_item_craft`, `item_crafted`, `anvil_update`, `furnace_smelt`, `prepare_item_enchant`, `player_enchant_item`, `enchant_item`, `right_click_block`, `right_click_item`, `left_click_block` | Container and crafting/enchanting events, including the inventory click hooks. |
| `world` | `level_load`, `level_save`, `level_unload`, `chunk_load`, `chunk_unload`, `weather_change`, `lightning_strike`, `portal_create`, `spawn_change` | World lifecycle, chunk, weather, lightning, portal, and spawn events. |

Every hook dispatches through `BridgeRuntime` with panic containment; native cancellation fields are written back from SDK cancelled state where the SDK event is cancellable.

## Runtime, host services, views, scheduler, commands

| Seam | Status | Behavior |
| --- | --- | --- |
| `BridgeRuntime` (`src/runtime.rs`) | Supported | `BridgeState` lives in an exclusive staged cell; a short-lived mutex only guards checkout/restore, and no global `Mutex` is held across plugin callbacks. Nested same-thread hook reentry is queued in a deferred action queue and drained after the outer callback (bounded by `MAX_DISPATCH_DEPTH`). `catch_unwind` isolates plugin panics and RAII guards restore state/plugin manager on unwind. |
| `ServerContext for ActiveBridgeContext` (`src/host/mod.rs`) | Supported | Wires event bus, services, commands, scoreboard, recipes, admin registries (bans/whitelist/operators), feedback sink, logger, permissions, config, data dir, pure scheduler, Folia scheduler handle, and all 11 capability host accessors. `with_world`, `with_container_world`, `with_player`, `broadcast`, and `send_plugin_message` bridge to native handles when a `ServerHost` is present (shared/level hook contexts expose the matching subset). `is_primary_thread()` remains `true`; `tick_phase()` reflects the bridge tick phase (`PreTick`/`PostTick`); online/offline player lookups use native `ServerHost` players (`offline_player*` remain `None`). |
| `ConfigStore` (`src/host/config.rs`) | Supported | `BridgeConfigStore` wraps `FileConfigStore` rooted at the plugin data dir (default `plugins`, configurable via `BridgeMod::with_data_dir`). Writes are atomic (temp file + rename); `ScopedConfigStore` guards plugin namespaces against traversal. |
| `PermissionProvider` (`src/host/permissions.rs`) | Supported | `BridgePermissionProvider` combines override map (`Tristate`) with native op level synced from `PermissionsChangedEvent`; fail-closed (`Undefined` unless explicitly granted; op threshold configurable). |
| `FeedbackSink` / logger (`src/host/feedback.rs`) | Supported | Logger forwards to native game log and records entries; feedback sink queues action-bar/sound events and flushes supported ones to native players each tick; broadcast and plugin message payloads forward through native host APIs. |
| Worlds and views (`src/host/worlds.rs`, `src/views/`) | Supported (native-backed) | `WorldView`, `EntityView`, and `PlayerView` are reachable via `with_world`/`with_container_world`/`with_player` and map block reads/writes, level time/weather/rules/border, entities/AI, player state, inventories/ender chests, PDC, potion effects, and equipment to native handles. Refused native writes return typed `SdkError::Unsupported`. |
| Folia schedulers (`src/scheduler.rs`) | Supported | `BridgeFoliaScheduler` implements `GlobalRegionScheduler`, `RegionScheduler`, `EntityScheduler`, and `AsyncScheduler` over a deterministic tick clock driven by `ServerTickEnd`: delayed/fixed-rate/repeating/retired-entity callbacks, owner-generation validation, manual cancel, panic isolation, and `FoliaHost::cancel_plugin` teardown across all task maps. Async callbacks run on the bridge tick thread with a bounded per-tick callback cap. The base `TestScheduler` advances on `ServerTickEnd` as well. |
| Commands (`src/commands.rs`) | Supported | Typed bidirectional adapter: native `CommandRegistration` entries become SDK `CommandSpec` handlers (with completer support), and SDK registrations are snapshotted/exported back to native command lists. Dispatch is panic-isolated and permission-aware through `CommandActor`. |
| `.smod` package validator (`src/smod/package.rs`) | Supported | Pure-Rust ZIP central-directory inspection, decompression, manifest (`api = "0.2"`, `side = "server"`) validation, required-file checks, Cargo/cdylib/README/LICENSE checks, size/depth/entry caps, and refusal of symlinks, path traversal, duplicate entries, and encrypted/unsupported archives. |
| `.smod` source-build loader (`src/smod/loader.rs`) | Supported (source-build path) | `prepare_source_harness` validates an `.smod` source tree, validates plugin type paths and crate identifiers, resolves bridge/`sunrise-mod-api` dependencies, and generates a standalone harness crate that registers the plugin with `BridgeMod` and runs it through `mod_api::testing::FakeHost`. It does not load prebuilt `cdylib` binaries. |

## Capability hosts (`src/capabilities/`, all 11 wired on `ActiveBridgeContext`)

All hosts are returned as `Some` by their `ServerContext` accessors, track owner generations, reject revoked owners, and expose per-plugin cleanup that is also invoked from `cleanup_plugin` during plugin teardown.

| Capability | Host adapter | Bridge status | Wired behavior and limits |
| --- | --- | --- | --- |
| `batch` | `BridgeBatchHost` | supported | Staged region batches with overlap detection, panic-isolated flush, native `edit_blocks` application with per-block fallback, and tick-end flush via `ServerEvent` tick handler. |
| `chunk_world` | `BridgeChunkWorldHost` | partial | Delegates full engine surface (world create/load/unload/delete, UUID lookup, tickets, pregen status/cancel, per-plugin cleanup) and queues native chunk loads; native chunk-load flushing and pregen tick progression are not driven from `server_tick` yet. |
| `display` | `BridgeDisplayHost` | supported | Sidebars, teams, and boss bars through `DisplayEngine`; tick/flush applies packets to native player/team/boss-bar APIs and cleans up owned objects per plugin/player. |
| `inventory_tx` | `BridgeInventoryTxHost` | supported | Owner-scoped atomic transactions over `InventoryTxEngine` with total-order locking, staged moves, stale detection, per-plugin abort, and player-disconnect cleanup method. |
| `network` | `BridgeNetworkHost` | partial | Channel registration/message queueing and generation revocation are wired; `transfer_player` returns `SdkError::Unsupported` and queued plugin messages are not flushed to native payload APIs by `NetworkHost` (server-context `send_plugin_message` does forward natively). |
| `hologram` | `BridgeHologramHost` | partial | Spawn/update/remove TextDisplay holograms via `HologramEngine` and native entity/text-display APIs with tick-end flush and per-plugin/player/chunk cleanup; per-player `SetPlayerVisibility` packets are currently ignored. |
| `effect` | `BridgeEffectHost` | supported | Typed particles and sounds through `EffectEngine`'s packet budget with tick/flush to native world particle and player sound APIs, plus per-plugin cleanup. |
| `custom_entity` | `BridgeCustomEntityHost` | supported | Bounded NBT custom-entity registry with quotas, ownership checks, and per-plugin cleanup via `CustomEntityEngine`. |
| `advancement` | `BridgeAdvancementHost` | partial | Award/revoke/progress/count and cleanup are wired via `AdvancementEngine`; `register_advancement`, `grant_criterion`, and `revoke_criterion` return `SdkError::Unsupported`. |
| `loot` | `BridgeLootHost` | supported | Bounded loot generation, pending handle consumption, custom table register/unregister/lookup, and per-plugin cleanup via `LootEngine`. |
| `enchantment` | `BridgeEnchantmentHost` | supported | Apply/remove/inspect enchantments, custom enchantment quotas, and per-plugin cleanup via `EnchantmentEngine`. |

## Command and production recipe status (`sunrise-plugin compat`)

`sunrise-plugin compat` / MCP `compat_matrix` report every capability as `live_server_host: "supported"` and the honest bridge status:

- **Supported**: capability hosts `batch`, `display`, `inventory_tx`, `effect`, `custom_entity`, `loot`, and `enchantment`; production recipes `multitick_scheduler`, `crash_safe_persistence`, `async_off_tick_planning`, `tick_budget_slicing`, `dedicated_sqlite_wal_conn`, and `chunked_purge`.
- **Partial**: capability hosts `advancement`, `chunk_world`, `hologram`, and `network`, plus recipe `world_uuid_guard` because `ChunkWorldHost` world UUID lookups are engine-backed rather than synchronized with native levels. The recipe still has a `WorldUuid::for_world_id` fallback.

`sunrise-plugin sim --host live` exercises the full SDK `LiveServerHost`; `--host bridge-strict` enables the CLI's bridge-parity strict mode.

## Real bridge E2E coverage (`tests/`)

- `tests/smod_bridge_e2e.rs`: `sunrise-perms` (enable, bidirectional commands, persisted groups, reload, clean shutdown), `sunrise-moderation` (ban/mute/warn/history commands and persisted state), `sunrise-coreprotect` (config file, live scheduler, `with_world`, block break/place hooks, SQLite WAL database, status command), and `.smod` directory validation + source-build harness planning.
- `tests/multi_plugin_bridge_e2e.rs`: `sunrise-vault` + `sunrise-essentials` sharing service registries, fallback when Vault is absent, all 11 capability hosts present, and clean teardown.
- `tests/vault_bridge_e2e.rs`: lifecycle teardown with a panicking sibling plugin contained.

## Honest remaining gaps / out of scope

- **`#8317` upstream seam rebase**: native `PlayerBodyRef` / `Incarnation` / `HookList` migration is pending upstream; the affected player handle lookup is isolated behind `NativePlayerHandle` (`src/host/players.rs`) so the rebase is localized.
- **Dynamic prebuilt `cdylib` drop-in loading**: not implemented. `.smod` archives are validated and loaded through the source-build harness path; prebuilt native libraries are not dlopened at runtime.
- **Client-side SDK surface**: the bridge is server-side only (`side = "server"`); client command executors and client capability hosts are out of scope.
- **Partial capability seams** listed above (advancement criteria/custom registration, network player transfer and native message flush, hologram per-player visibility, chunk-world pregen/native chunk tick wiring, and engine-backed `world_uuid_guard` UUID sync).
- Borrowed native call-scoped views cannot escape callbacks; SDK snapshot/owned types are used instead. Offline player handles (`offline_player*`) are not bridged.
