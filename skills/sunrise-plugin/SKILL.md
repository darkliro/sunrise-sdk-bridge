---
name: sunrise-plugin
description: Build, check, verify, and package Sunrise SDK 8.x plugins for vanilla Sunrise using the sunrise-plugin CLI or MCP server and the sunrise-sdk-bridge runtime.
---

# Sunrise Plugin Development

Use this skill when writing or modifying a Sunrise plugin (Rust crate targeting `sunrise-plugin-sdk` 8.x and packaged as a `.smod` through `sunrise-sdk-bridge`). Works in Claude Code, Codex, Cursor, Antigravity, and OpenCode.

## Golden rules

- Pin `sunrise-plugin-sdk` to `v8.1.2`; declare `ApiVersion::new(8, 0)` in `PluginMeta`. An 8.0 host rejects 7.x and plugins without an API version.
- Put `#![forbid(unsafe_code)]` at the crate root. The SDK is zero-production-unsafe; any `unsafe` construct fails the strict AST check.
- Import from `sunrise_plugin_sdk::prelude::*` and never invent Spigot/Paper/Bukkit APIs; if the SDK has no such type or method, do not call it.
- Capabilities are optional. Call `ctx.server().<cap>_host()` first; mint the owner token with `ctx.<owner>()` only when the host returns `Some`, and take the graceful `None` fallback when it does not (log once, skip the feature).
- Owner tokens bind registrations, batches, and scheduled work to the plugin; never forge names or reuse tokens across plugins.
- Always clean up in `on_disable`: remove or stop plugin-owned state and resources, and let owner-bound registrations be cleaned up by the manager. Do not leave tasks, displayed entities, or open transactions running after disable.
- Keep lifecycle hooks and handlers panic-free (`?`, no `unwrap`/`expect`/`panic!`/`todo!`/`unimplemented!`/`unreachable!`); return `SdkResult<()>` and let the host isolate faults.
- Clean-room policy: port behavior as an independent Rust implementation. Never copy, translate, link, or depend on upstream Java plugin code or Bukkit/Paper/CraftBukkit classes; the plugin README must carry the clean-room notice and the crate must ship a root `LICENSE` file.

## Sunrise Launcher source-build contract

A plugin directory is launcher-ready and packable only when all of these hold (enforced by `doctor`, `check`, `pack`, `verify`, and `.smod` archive inspection):

- **Manifest** — `sunrise-mod.toml` validates against the strict API 0.2 launcher schema with no unknown fields: `id` matches `[a-z0-9_]{1,64}` and is not a reserved Windows device name; non-empty `name`, `version`, and `license = "MIT"`; `api = "0.2"`; `side = "server"`; `capabilities = ["registries"]` exactly (no other values); non-empty `[native]` table with non-empty `game = "26.3"` and an exact 40-character lowercase hex `sunrise` revision (optional `mixins` must also be 40-hex lowercase).
- **Cargo pin** — `Cargo.toml` depends on the SDK by git tag: `sunrise-plugin-sdk = { git = "https://github.com/darkliro/sunrise-plugin-sdk", tag = "v8.1.2" }` with non-empty `git` and exact `tag = "v8.1.2"`. Never use `path =` anywhere (`[dependencies]`, dev/build, target-specific, or workspace dependencies); pin `rust-version = "1.88"` or newer and declare `[lib] crate-type` including `"cdylib"` (use `["cdylib", "rlib"]`).
- **Lockfile** — `Cargo.lock` is present, valid TOML, and pins a `sunrise-plugin-sdk` package. Run `cargo generate-lockfile` in the plugin directory BEFORE `check`, `verify`, or `pack`.
- **License** — a root `LICENSE` file exists with at least 32 non-whitespace characters and no placeholder markers (`todo`, `tbd`, `placeholder`). Alternative filenames such as `LICENSE.md` do not satisfy the launcher check.
- **Clean-room README** — a root `README.md` exists and declares a `Clean-room`/`clean room` implementation with the exact phrase `zero upstream Java code`.
- **Rust AST static checks** — `src/lib.rs` exists, parses with `syn`, and declares `#![forbid(unsafe_code)]`. Every violation is an error diagnostic (no warnings-as-pass): any `unsafe` construct (`unsafe fn`/`trait`/`impl`/block, extern blocks), and in lifecycle/handler scopes (lifecycle-named functions such as `on_*`, `handle_*`, `*_handler`, tick/enable/disable/register/join/stopping names, plus closures passed to `register_command`/`subscribe`) any `unwrap()`/`expect()`/`panic!`/`todo!`/`unimplemented!`/`unreachable!`, or blocking `std::fs`, `std::thread::sleep`, or `std::net` calls (including aliased imports). Performance rules add `E_PERF_LOCK_IN_LOOP` for lock acquisition inside lifecycle loops and `E_PERF_DB_OPEN_IN_TICK` for database opens in tick/handler scopes (`Connection::open` is allowed in `on_enable`/`on_load`). `#[cfg(test)]` items are skipped; comments and string literals are ignored.
- **Archive readiness** — `verify <plugin.smod>` runs the full archive checks: required root entries (`sunrise-mod.toml`, `Cargo.toml`, `Cargo.lock`, `src/lib.rs`, `LICENSE`, `README.md`), manifest/native schema, SDK pin, lockfile, license, README clean-room wording, `rust-version`, `cdylib` crate type, a root cdylib artifact (`lib*.so`, `*.dylib`, `*.dll`), and AST analysis of all `src/**/*.rs` files.
- The plugin registers through compile-time bridge registration in the `.smod`; there is no dynamic runtime plugin loader.

## Capability map

Each capability is available only when the matching `ServerContext` accessor returns `Some`; mint its owner token via the matching `PluginContext` method after that check. The SDK/live server supports all 11; `sunrise-sdk-bridge`'s `ActiveBridgeContext` currently returns `None` for optional capability hosts, so always keep the graceful fallback.

| Capability | `ServerContext` accessor | `PluginContext` owner method |
| --- | --- | --- |
| `batch` | `batch_host()` | `batch_owner()` |
| `chunk_world` | `chunk_world_host()` | `chunk_ticket_owner()` |
| `display` | `display_host()` | `display_owner()` |
| `inventory_tx` | `inventory_tx_host()` | `inventory_tx_owner()` |
| `network` | `network_host()` | `network_owner()` |
| `hologram` | `hologram_host()` | `hologram_owner()` |
| `effect` | `effect_host()` | `effect_owner()` |
| `custom_entity` | `custom_entity_host()` | `custom_entity_owner()` |
| `advancement` | `advancement_host()` | `advancement_owner()` |
| `loot` | `loot_host()` | `loot_owner()` |
| `enchantment` | `enchantment_host()` | `enchantment_owner()` |

Guard pattern:

`ctx.server()` takes `&mut self` while `ctx.display_owner()` takes `&self`, so check availability first and only then mint the owner. Never hold the `display_host()` borrow across `ctx.display_owner()` (E0502).

```rust
let has_display = ctx.server().display_host().is_some();
if has_display {
    let owner = ctx.display_owner();
    if let Some(host) = ctx.server().display_host() {
        // use host + owner
    }
} else {
    ctx.logger().warn(ctx.plugin_name(), "display capability unavailable; skipping");
}
```

## Production recipes

The CLI and MCP server also ship 7 production recipes alongside the 11 host capabilities (18 catalog entries total); fetch them with `sunrise-plugin lookup <recipe>` (MCP: `lookup_capability`):

- `multitick_scheduler` — store `FoliaOwner` + `FoliaTaskId` from `GlobalRegionScheduler::run_at_fixed_rate` and cancel with `global_scheduler_mut().cancel(&owner, task)` in `on_disable`. The bridge currently returns `SdkError::Schedule(ScheduleError::Unsupported)` for Folia schedulers, so treat the error path as unsupported rather than panicking.
- `crash_safe_persistence` — atomic `.tmp` write, `sync_all()`, and `rename()` with dirty tracking, flushing on `PlayerQuitEvent` and in `on_disable`.
- `world_uuid_guard` — resolve `WorldUuid` via `ChunkWorldHost::world_uuid` with `WorldUuid::for_world_id` fallback, pre-validate it before writes, and clear it in `on_disable`.
- `async_off_tick_planning` — plan expensive work on a dedicated `std::thread::spawn` worker fed by an `mpsc::channel`, drain finished plans with `Receiver::try_recv` on the tick, and drop the sender and join the worker in `on_disable`.
- `tick_budget_slicing` — bound each tick's apply work with `Instant::now` against `MAX_TICK_BUDGET` and resume chunked work on the next tick; clear pending work in `on_disable`.
- `dedicated_sqlite_wal_conn` — open separate writer and reader `rusqlite::Connection` handles in `on_enable` with WAL journal mode and NORMAL synchronous, keeping opens off the tick path and checkpointing/closing in `on_disable`.
- `chunked_purge` — purge old rows in bounded 5,000-row `DELETE` batches with passive WAL checkpoints and `PRAGMA journal_size_limit = 67108864`.

Config persistence with `ConfigStore::load_raw` / `save_raw`: load plugin files through `ctx.config().load_raw("config.toml")?` in `on_enable`; inside server callbacks scope paths with `ScopedConfigStore::new(server.config(), &plugin)`; persist with `ConfigStore::save_raw(...)`; and flush dirty state in `PlayerQuitEvent` and `on_disable`. The `storage` scaffold variant generates this atomic dirty-tracked pattern.

## Java structural audit v3 and migration cookbook

`audit-java` produces `schema_version = 3` using strict structural extraction: `java_syntax` parses Java packages, imports, types, fields, methods, annotations, and string literals (`java.parse` diagnostics on failure), while `java_project` extracts `plugin.yml`/`paper-plugin.yml` metadata and commands/permissions, detects Maven/Gradle builds and submodules, parses `config.yml`, extracts SQL `CREATE TABLE` schemas, and maps `@EventHandler` methods to SDK events (`config.parse` diagnostics on failure). Each finding has target-split `live_status` and `bridge_status` (`supported`, `recipe`, `bridge-gap`, `unsupported`), `occurrences`/`total_occurrences`, and at most 20 `locations` with `location_limit = 20`, `locations_truncated`, and `omitted_locations`.

Run `sunrise-plugin audit-java <java_plugin_dir> --markdown` first, then `sunrise-plugin port-slice <java_plugin_dir> --markdown` (optionally `--out-dir <dir>`) to break the business logic into ordered atomic scheduled-task, command, and event-handler slices with exact Java source lines, imports, config keys, SQL tables, permissions, Sunrise SDK targets, and dependencies. Then `sunrise-plugin scaffold <name> --from-audit <audit.json>` or `sunrise-plugin scaffold <name> --java-dir <java_plugin_dir>` (or `--capabilities` manually), then `cargo generate-lockfile` before `check`/`verify`. Audit-driven scaffolds generate typed modules when the report has matching structure: `src/config.rs` + `resources/config.toml` (adds `serde` derive and `toml`), `src/commands.rs`, `src/events.rs` (unsupported events emit `codegen.event_unsupported` warnings), and `src/storage.rs` (adds `rusqlite` with `bundled`, no default features), plus a tailored multi-case behavioral oracle `sim.toml` generated by `oracle_gen` (`permission_denied`, `permission_granted`, `lifecycle_reload`, and `crash_persistence` when SQL storage is involved).

| Bukkit / Paper / Folia concept | Sunrise SDK 8.1.2 target | Notes |
| --- | --- | --- |
| `JavaPlugin` (`onEnable` / `onDisable`), `plugin.yml` / `paper-plugin.yml` | `Plugin` impl (`on_enable` / `on_disable`), `PluginMeta` + `ApiVersion::new(8, 0)`, `sunrise-mod.toml` + `Cargo.toml` | Scaffold or `--from-audit`/`--java-dir`; keep lifecycle hooks panic-free and clean up in `on_disable`. |
| `Listener`, `@EventHandler`, `EventPriority`, `Cancellable` / `setCancelled` | `EventBus::subscribe` and typed SDK events | Preserve ordering explicitly and use handler results for cancellation. |
| `CommandExecutor`, `TabCompleter`, Brigadier `/ LiteralArgumentBuilder` | `CommandSpec` + `CommandHost` (`ctx.register_command` / `register_command_with_completer`) | Declare typed arguments and usage instead of imperative parsing. |
| `BukkitScheduler`, `BukkitRunnable`, `runTaskTimer`, Folia `GlobalRegionScheduler` / `RegionScheduler` / `EntityScheduler` / `AsyncScheduler` | `multitick_scheduler` recipe: `GlobalRegionScheduler::run_at_fixed_rate` + `FoliaOwner` / `FoliaTaskId` cancel in `on_disable` | Live host supports the contract; bridge currently returns typed `ScheduleError::Unsupported`. |
| `PersistentDataContainer`, `NamespacedKey`, `PersistentDataType` | `sunrise_plugin_sdk::pdc::{PersistentDataContainer, NamespacedKey, PdcValue}` via `Entity::pdc` / `Player::pdc` with typed `PdcValue` entries | Not `NbtCompound`; bridge PDC support is a bridge-gap. |
| `NBTTagCompound` / `CompoundTag` raw NBT | `NbtCompound` + `crash_safe_persistence` recipe | Atomic `.tmp` + `sync_all()` + `rename()`, flush on `PlayerQuitEvent` and `on_disable`. |
| YAML / `FileConfiguration`, JDBC / SQLite storage | TOML config + typed deserialization; plugin data-dir storage / optional `rusqlite` scaffold module | Keep storage off the tick thread; bridge `MemoryConfigStore` is in-memory only. |
| `ItemStack` / `ItemMeta` / `ItemFactory` | Sunrise `ItemStack` / `ItemMeta` | Rebuild item construction with SDK types; no Bukkit wrappers. |
| `BlockData` / `setType` block edits | `BatchHost` (`batch` capability) | Group writes into atomic batches; bridge capability host returns `None`. |
| Adventure / MiniMessage; `ChatColor` legacy chat | `Component` / MiniMessage | Convert legacy formatting to structured text components. |
| `Player`, `Entity`, `World` APIs, `WorldCreator` / chunk tickets | SDK `Player` / `Entity` / `World` views, `ChunkWorldHost` (`chunk_world`) | Live host contract; bridge `with_world` / `with_player` are not wired yet (`false`). |
| Holograms / ArmorStand rendering, custom entities / NPCs | `HologramHost` (`hologram`), `CustomEntityHost` (`custom_entity`) | Replace rendering/NPC plugins with SDK capabilities; bridge hosts return `None`. |
| Advancements, loot tables, custom enchantments | `AdvancementHost`, `LootHost`, `EnchantmentHost` (8.1 additive) | Accessors default to `None` on 8.0 hosts; bridge returns `None`. |
| Permissions / `hasPermission` / LuckPerms | Sunrise permission checks or external group adapter | Map nodes explicitly; external permission plugins need an adapter. |
| `net.minecraft.*` NMS, CraftBukkit internals | Unsupported — rewrite via `NetworkHost` or a supported host capability | No NMS/CraftBukkit bridge exists; audit reports these as blockers. |

## Minimal compiling skeleton

If you are not using `scaffold`, start from these files (swap `my-plugin` / `my_plugin` for your name), include a root `LICENSE` file, and add a `README.md` with `clean-room` and the exact phrase `zero upstream Java code`.

`Cargo.toml`:

```toml
[package]
name = "my-plugin"
version = "0.1.0"
edition = "2024"
rust-version = "1.88"
license = "MIT"
publish = false

[lib]
crate-type = ["cdylib", "rlib"]

[workspace]

[dependencies]
sunrise-plugin-sdk = { git = "https://github.com/darkliro/sunrise-plugin-sdk", tag = "v8.1.2" }
```

`sunrise-mod.toml`:

```toml
id = "my_plugin"
name = "my-plugin"
version = "0.1.0"
description = "A Sunrise Minecraft server plugin"
license = "MIT"
api = "0.2"
side = "server"
capabilities = ["registries"]

[native]
game = "26.3"
sunrise = "72f9a5b6c515ff687ef9df646bb2b897d59b4f8c"
```

Run `cargo generate-lockfile` after creating the crate so `Cargo.lock` pins the SDK.

`src/lib.rs`:

```rust
#![forbid(unsafe_code)]

use sunrise_plugin_sdk::prelude::*;

pub const PLUGIN_NAME: &str = "my-plugin";

pub fn plugin_meta() -> PluginMeta {
    PluginMeta::new(PLUGIN_NAME, env!("CARGO_PKG_VERSION"))
        .with_api_version(ApiVersion::new(8, 0))
}

pub struct MyPlugin {
    meta: PluginMeta,
}

impl MyPlugin {
    pub fn new() -> Self {
        Self { meta: plugin_meta() }
    }
}

impl Default for MyPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for MyPlugin {
    fn meta(&self) -> &PluginMeta {
        &self.meta
    }

    fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        ctx.logger().info(PLUGIN_NAME, "enabled");
        Ok(())
    }

    fn on_disable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        ctx.logger().info(PLUGIN_NAME, "disabled");
        Ok(())
    }
}
```

## Workflow

Use the `sunrise-plugin` CLI (v0.7.0) or its MCP server (`sunrise-plugin mcp`). The happy path is **audit-java → port-slice → scaffold → cargo generate-lockfile → check → sim → bench → verify** (with `doctor`, `lookup`, `pack`, and `compat` as helpers):

0. **Doctor** — check your local toolchain and environment before building: `sunrise-plugin doctor` (optionally `sunrise-plugin doctor <plugin_dir>` to validate launcher readiness; MCP: `doctor_plugin`).
1. **Audit Java** (ports) — structurally audit the Bukkit/Paper/Folia plugin directory before writing Rust: `sunrise-plugin audit-java <java_plugin_dir>` or `sunrise-plugin audit-java <java_plugin_dir> --markdown` for a readable migration plan (MCP: `audit_java_plugin`). The JSON report feeds `scaffold --from-audit`; `--java-dir` audits inline.
2. **Port-slice Java** (ports) — extract atomic migration slices: `sunrise-plugin port-slice <java_dir> [--out-dir <dir>] [--markdown]` (MCP: `extract_port_slices`). Slices cover scheduled tasks, commands, and event handlers with exact Java source lines, imports, config keys, SQL tables, permissions, Sunrise SDK targets, dependency order (`depends_on`), and target files; `--out-dir` writes `port-slices.json`, `PORT_SLICES.md`, and per-slice Markdown files.
3. **Scaffold** — create a plugin crate: `sunrise-plugin scaffold my-plugin --capabilities display,effect` (MCP: `scaffold_plugin` or one-step `port_java_to_scaffold` with `java_dir`/`audit_report`). Choose a starter with `--variant minimal|standard|storage` (default `standard`), or generate a migration starter from an audit JSON with `--from-audit <audit.json>` or directly from Java sources with `--java-dir <java_dir>` which derive name, capabilities, variant, and codegen modules (override with `--variant`/`--capabilities`). Audit-driven scaffolds also emit a multi-case behavioral oracle `sim.toml`. Recipes are lookup-only and cannot be scaffolded.
4. **Lockfile** — run `cargo generate-lockfile` in the new crate directory so `Cargo.lock` exists and pins `sunrise-plugin-sdk`.
5. **Look up** — read the exact API contract for a capability or recipe before implementing it. CLI: `sunrise-plugin lookup <capability|recipe|list>` (for example `sunrise-plugin lookup display`, `sunrise-plugin lookup multitick_scheduler`, `sunrise-plugin lookup async_off_tick_planning`, or `sunrise-plugin lookup dedicated_sqlite_wal_conn`). The catalog has 18 entries: 11 host capabilities + 7 production recipes. Search the catalog by keyword with `sunrise-plugin lookup --search <query>`. MCP: `lookup_capability` with `{"capability":"display"}` (or `{"capability":"list"}`), plus keyword search.
6. **Implement** — edit `src/lib.rs` and generated modules using only SDK 8.1.2 APIs and the golden rules above. Keep the launcher source-build contract intact; performance AST rules reject `E_PERF_LOCK_IN_LOOP` and `E_PERF_DB_OPEN_IN_TICK`.
7. **Check** — statically validate the plugin, manifest, lockfile, LICENSE/README, and strict AST rules (including performance rules): `sunrise-plugin check my-plugin` (MCP: `check_plugin`); add `--cargo` to also run `cargo test` and `cargo clippy --all-targets -- -D warnings`. Every diagnostic fails the check; fix them all before continuing.
8. **Simulate** — boot the plugin in a temporary in-process harness and run scripted actions: `sunrise-plugin sim my-plugin` (MCP: `sim_plugin` with `{"path":"my-plugin"}`). Optional `--plugin-type <StructName>`, `--actions "<script>"`, and `--host live|bridge-strict` (or `host = "live" | "bridge-strict"` in the scenario TOML). `--host live` (default) runs against the full live host; `--host bridge-strict` fails when the plugin requires an optional capability that `ActiveBridgeContext` currently returns `None` for. Inline actions support `join <player>`, `cmd <player> <command>`, `console_cmd <command>`, `op <player>`, `perm`/`grant_perm <player> <permission>`, `deny_perm <player> <permission>`, `assert_perm <player> <permission> <true|false|undefined>`, `tp <player> <x> <y> <z> [world]`, `place <player> <x> <y> <z> <material> [world]`, `break <player> <x> <y> <z> [world]`, `assert_block <x> <y> <z> <material> [world]`, `spawn_entity <x> <y> <z> <entity_type> [world]`, `open_container <player> <x> <y> <z> <kind> [world]`, `give_item <player> <material> <count>`, `assert_inventory <player> <material> <count>`, `assert_entity_count <entity_type> <count> [world]`, `tick <n>`, `reload`, `crash_restart`, `assert_msg <substring>`, `assert_no_msg <substring>`, and `quit <player>`, for example `"join TestPlayer; cmd TestPlayer /hello; assert_msg Hello; place TestPlayer 64 64 0 stone; assert_block 64 64 0 stone; tick 5; quit TestPlayer"`.
   - **Permissions (Sim v3 fail-closed)**: unset nodes resolve to `Tristate::Undefined`, never `true`; `op` only sets operator status and grants no permission nodes; use `grant_perm`/`perm`, `deny_perm`, and `assert_perm <player> <permission> true|false|undefined`.
   - The JSON summary includes `enabled`, `disabled`, `actions_executed`, `ticks_advanced`, `command_results`, `bridge_strict_mode`, `errors`, `error_frames`, and per-case `cases`. For repeatable checks, use a declarative `.sim.toml` scenario: `sunrise-plugin sim my-plugin --scenario sim.toml` with either `actions` or multi-case `[[cases]]` entries (`name`, `actions`, optional `host`, optional `timeout_secs`; top-level `host`/`timeout_secs` act as defaults). Audit-driven scaffolds generate oracle cases `permission_denied`, `permission_granted`, `lifecycle_reload`, and (with SQL storage) `crash_persistence`.
9. **Benchmark** — validate performance at 20 TPS / 50 ms cadence: `sunrise-plugin bench my-plugin [--ticks N] [--events-per-tick N] [--slo-p99-ms F] [--slo-max-ms F] [--release]` (MCP: `bench_plugin`). The harness dispatches real EventBus events and commands, reports MSPT p50/p95/p99/max and `vm_hwm_mib`, and enforces strict `<` SLO assertions (`mspt_p99_ms < slo_p99_ms`, `mspt_max_ms < slo_max_ms`, zero dropped ticks or harness errors).
10. **Verify** — run the end-to-end gate: `sunrise-plugin verify my-plugin` (MCP: `verify_plugin`; takes the plugin directory, or an existing `.smod` archive). Verify runs `check` with cargo test and clippy, executes `sim.toml` when present, packs a temporary `.smod`, and inspects the archive entries (manifest, `Cargo.toml`, `Cargo.lock`, `src/lib.rs` AST analysis, `LICENSE`, `README.md`, root cdylib). On an existing `.smod`, verify runs the full archive readiness checks directly.
11. **Pack** — when you need the artifact, build the native package: `sunrise-plugin pack my-plugin my-plugin.smod` (MCP: `pack_smod`).
12. **Compat** — inspect the SDK/live-host vs bridge capability matrix: `sunrise-plugin compat` (MCP: `compat_matrix`).

Never skip `check_plugin` before `pack_smod`. The bridge runs plugins via compile-time registration in the `.smod`; there is no dynamic runtime plugin loader.

## MCP server v2.1

`sunrise-plugin mcp` implements MCP protocol version `2025-06-18` (also negotiates `2024-11-05`):

- **Tools (12):** `scaffold_plugin` (accepts `variant`, `from_audit`, `java_dir`, or inline `audit_report`), `port_java_to_scaffold` (one-step audit+scaffold requiring either `java_dir` or inline `audit_report` JSON object/string/path, plus optional `name`, `out_dir`, `capabilities`, `variant`), `lookup_capability` (contract lookup plus catalog search across 11 host capabilities and 7 production recipes), `check_plugin`, `sim_plugin` (accepts `host`: `live` or `bridge-strict`), `bench_plugin` (accepts `path`, `ticks`, `events_per_tick`, `slo_p99_ms`, `slo_max_ms`, `release`), `extract_port_slices` (accepts `java_dir`, optional `out_dir`), `pack_smod`, `doctor_plugin`, `verify_plugin`, `audit_java_plugin`, and `compat_matrix`. Every tool advertises `outputSchema` and `annotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`).
- **Bounded responses (`mcp_budget`):** modern `2025-06-18` tool results return a concise text summary plus byte-bounded `structuredContent` (32 KiB, `_truncation` metadata, protected `ok`/`errors`/`checks`/`diagnostics` keys) without duplicating the full payload in text; legacy `2024-11-05` omits `structuredContent` and returns bounded JSON text (32 KiB).
- **Resources (21 total: `3 + 18`):** `sunrise://skill` (this skill), `sunrise://llms.txt` (machine index), `sunrise://compat` (compatibility matrix/contract), and `sunrise://capability/{id}` for all 11 host capabilities and 7 production recipes. The server answers `resources/list`, `resources/templates/list`, and `resources/read`.
- **Prompts (4):** `build-plugin` — guided end-to-end workflow for a new plugin; `port-java-plugin` — `port_java_to_scaffold` → check → simulate → verify workflow for Bukkit/Paper/Folia ports; `port-business-logic` — slice-by-slice porting with `extract_port_slices`, oracle `sim_plugin` cases, `bench_plugin` 20 TPS SLO check, and `verify_plugin`; `fix-diagnostics` — iterative check/sim repair loop for failing diagnostics.
