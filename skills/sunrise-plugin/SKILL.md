---
name: sunrise-plugin
description: Build, check, verify, and package Sunrise SDK 8.x plugins for vanilla Sunrise using the sunrise-plugin CLI or MCP server and the sunrise-sdk-bridge runtime.
---

# Sunrise Plugin Development

Use this skill when writing or modifying a Sunrise plugin (Rust crate targeting `sunrise-plugin-sdk` 8.x and packaged as a `.smod` through `sunrise-sdk-bridge`). Works in Claude Code, Codex, Cursor, Antigravity, and OpenCode.

## Golden rules

- Pin `sunrise-plugin-sdk` to `v8.1.2`; declare `ApiVersion::new(8, 0)` in `PluginMeta`. An 8.0 host rejects 7.x and plugins without an API version.
- Put `#![forbid(unsafe_code)]` at the crate root. The SDK is zero-production-unsafe.
- Import from `sunrise_plugin_sdk::prelude::*` and never invent Spigot/Paper/Bukkit APIs; if the SDK has no such type or method, do not call it.
- Capabilities are optional. Call `ctx.server().<cap>_host()` first; mint the owner token with `ctx.<owner>()` only when the host returns `Some`, and take the graceful `None` fallback when it does not (log once, skip the feature).
- Owner tokens bind registrations, batches, and scheduled work to the plugin; never forge names or reuse tokens across plugins.
- Always clean up in `on_disable`: remove or stop plugin-owned state and resources, and let owner-bound registrations be cleaned up by the manager. Do not leave tasks, displayed entities, or open transactions running after disable.
- Keep lifecycle hooks panic-free (`?`, no `unwrap`/`expect`); return `SdkResult<()>` and let the host isolate faults.
- Clean-room policy: port behavior as an independent Rust implementation. Never copy, translate, link, or depend on upstream Java plugin code or Bukkit/Paper/CraftBukkit classes; the plugin README must carry the clean-room notice and the crate must ship a `LICENSE` file.

## Sunrise Launcher source-build contract

A plugin directory is launcher-ready and packable only when all of these hold (enforced by `doctor`, `check`, `pack`, and `verify`):

- `Cargo.toml` depends on the SDK by git tag: `sunrise-plugin-sdk = { git = "https://github.com/darkliro/sunrise-plugin-sdk", tag = "v8.1.2" }`. Never use `path =`; pin `rust-version = "1.88"` or newer and declare `[lib] crate-type = ["cdylib", "rlib"]`.
- `sunrise-mod.toml` validates with `side = "server"`, `api = "0.2"`, and a non-empty `[native]` table (for example `game = "26.3"` and the target `sunrise` revision).
- A `LICENSE` file exists at the plugin root (`LICENSE`, `LICENSE.md`, `LICENSE-MIT`, or `LICENSE-APACHE`), and the generated README carries clean-room wording: an independent Rust implementation for Sunrise SDK 8.1.2 with zero upstream Java code.
- `Cargo.lock` is present before packing; run `cargo generate-lockfile` or `cargo build --lib` if it is missing.
- `src/lib.rs` starts with `#![forbid(unsafe_code)]` and the plugin registers through compile-time bridge registration in the `.smod`; there is no dynamic runtime plugin loader.
- Launcher warnings for blocking `sleep`/filesystem calls in tick or lifecycle code and `unwrap`/`expect` in lifecycle code must be resolved.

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

The CLI and MCP server also ship three production recipes alongside the 11 capabilities; fetch them with `sunrise-plugin lookup <recipe>` (MCP: `lookup_capability`):

- `multitick_scheduler` — store `FoliaOwner` + `FoliaTaskId` from `GlobalRegionScheduler::run_at_fixed_rate` and cancel with `global_scheduler_mut().cancel(&owner, task)` in `on_disable`. The bridge currently returns `SdkError::Schedule(ScheduleError::Unsupported)` for Folia schedulers, so treat the error path as unsupported rather than panicking.
- `crash_safe_persistence` — atomic `.tmp` write, `sync_all()`, and `rename()` with dirty tracking, flushing on `PlayerQuitEvent` and in `on_disable`.
- `world_uuid_guard` — resolve `WorldUuid` via `ChunkWorldHost::world_uuid` with `WorldUuid::for_world_id` fallback, pre-validate it before writes, and clear it in `on_disable`.

## Bukkit/Paper/Folia → Sunrise SDK 8.1.2 migration cookbook

Run `sunrise-plugin audit-java <java_plugin_dir> --markdown` first, then scaffold from the JSON audit report with `sunrise-plugin scaffold <name> --from-audit <audit.json>` (or `--capabilities` manually).

| Bukkit / Paper / Folia concept | Sunrise SDK 8.1.2 target | Notes |
| --- | --- | --- |
| `JavaPlugin` (`onEnable` / `onDisable`), `plugin.yml` / `paper-plugin.yml` | `Plugin` impl (`on_enable` / `on_disable`), `PluginMeta` + `ApiVersion::new(8, 0)`, `sunrise-mod.toml` + `Cargo.toml` | Scaffold or `--from-audit`; keep lifecycle hooks panic-free and clean up in `on_disable`. |
| `Listener`, `@EventHandler`, `EventPriority`, `Cancellable` / `setCancelled` | `EventBus::subscribe` and typed SDK events | Preserve ordering explicitly and use handler results for cancellation. |
| `CommandExecutor`, `TabCompleter`, Brigadier `/ LiteralArgumentBuilder` | `CommandSpec` + `CommandHost` (`ctx.register_command` / `register_command_with_completer`) | Declare typed arguments and usage instead of imperative parsing. |
| `BukkitScheduler`, `BukkitRunnable`, `runTaskTimer`, Folia `GlobalRegionScheduler` / `RegionScheduler` / `EntityScheduler` / `AsyncScheduler` | `multitick_scheduler` recipe: `GlobalRegionScheduler::run_at_fixed_rate` + `FoliaOwner` / `FoliaTaskId` cancel in `on_disable` | Live host supports the contract; bridge currently returns typed `ScheduleError::Unsupported`. |
| `PersistentDataContainer`, `NamespacedKey`, `NBTTagCompound` / `CompoundTag` | `NbtCompound` + `crash_safe_persistence` recipe | Atomic `.tmp` + `sync_all()` + `rename()`, flush on `PlayerQuitEvent` and `on_disable`. |
| YAML / `FileConfiguration`, JDBC / SQLite storage | TOML config + typed deserialization; plugin data-dir storage | Keep storage off the tick thread; bridge `MemoryConfigStore` is in-memory only. |
| `ItemStack` / `ItemMeta` / `ItemFactory` | Sunrise `ItemStack` / `ItemMeta` | Rebuild item construction with SDK types; no Bukkit wrappers. |
| `BlockData` / `setType` block edits | `BatchHost` (`batch` capability) | Group writes into atomic batches; bridge capability host returns `None`. |
| Adventure / MiniMessage; `ChatColor` legacy chat | `Component` / MiniMessage | Convert legacy formatting to structured text components. |
| `Player`, `Entity`, `World` APIs, `WorldCreator` / chunk tickets | SDK `Player` / `Entity` / `World` views, `ChunkWorldHost` (`chunk_world`) | Live host contract; bridge `with_world` / `with_player` are not wired yet (`false`). |
| Holograms / ArmorStand rendering, custom entities / NPCs | `HologramHost` (`hologram`), `CustomEntityHost` (`custom_entity`) | Replace rendering/NPC plugins with SDK capabilities; bridge hosts return `None`. |
| Advancements, loot tables, custom enchantments | `AdvancementHost`, `LootHost`, `EnchantmentHost` (8.1 additive) | Accessors default to `None` on 8.0 hosts; bridge returns `None`. |
| Permissions / `hasPermission` / LuckPerms | Sunrise permission checks or external group adapter | Map nodes explicitly; external permission plugins need an adapter. |
| `net.minecraft.*` NMS, CraftBukkit internals | Unsupported — rewrite via `NetworkHost` or a supported host capability | No NMS/CraftBukkit bridge exists; audit reports these as blockers. |

## Minimal compiling skeleton

If you are not using `scaffold`, start from these files (swap `my-plugin` / `my_plugin` for your name) and include a `LICENSE` file with clean-room wording in `README.md`.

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
capabilities = []

[native]
game = "26.3"
sunrise = "72f9a5b6c515ff687ef9df646bb2b897d59b4f8c"
```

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

Use the `sunrise-plugin` CLI (v0.5.0) or its MCP server (`sunrise-plugin mcp`). The happy path is **audit-java → scaffold → check → sim → verify** (with `doctor`, `lookup`, `pack`, and `compat` as helpers):

0. **Doctor** — check your local toolchain and environment before building: `sunrise-plugin doctor` (optionally `sunrise-plugin doctor <plugin_dir>` to validate launcher readiness; MCP: `doctor_plugin`).
1. **Audit Java** (ports) — audit the Bukkit/Paper/Folia plugin directory before writing Rust: `sunrise-plugin audit-java <java_plugin_dir>` or `sunrise-plugin audit-java <java_plugin_dir> --markdown` for a readable migration plan (MCP: `audit_java_plugin`). The JSON report feeds `scaffold --from-audit`.
2. **Scaffold** — create a plugin crate: `sunrise-plugin scaffold my-plugin --capabilities display,effect` (MCP: `scaffold_plugin`). Choose a starter with `--variant minimal|standard|storage` (default `standard`), or generate a migration starter from an audit JSON with `--from-audit <audit.json>` which derives the name, capabilities, and variant (override the variant with `--variant`). Recipes are lookup-only and cannot be scaffolded.
3. **Look up** — read the exact API contract for a capability or recipe before implementing it. CLI: `sunrise-plugin lookup <capability|recipe|list>` (for example `sunrise-plugin lookup display`, `sunrise-plugin lookup multitick_scheduler`, `sunrise-plugin lookup crash_safe_persistence`, or `sunrise-plugin lookup world_uuid_guard`). Search the catalog by keyword with `sunrise-plugin lookup --search <query>`. MCP: `lookup_capability` with `{"capability":"display"}` (or `{"capability":"list"}`), plus keyword search.
4. **Implement** — edit `src/lib.rs` using only SDK 8.1.2 APIs and the golden rules above. Keep the launcher source-build contract intact.
5. **Check** — statically validate the plugin, manifest, and launcher readiness: `sunrise-plugin check my-plugin` (MCP: `check_plugin`); add `--cargo` to also run `cargo test` and `cargo clippy --all-targets -- -D warnings`. Fix every diagnostic before continuing.
6. **Simulate** — boot the plugin in a temporary in-process harness and run scripted actions: `sunrise-plugin sim my-plugin` (MCP: `sim_plugin` with `{"path":"my-plugin"}`). Optional `--plugin-type <StructName>`, `--actions "<script>"`, and `--host live|bridge-strict` (or `host = "live" | "bridge-strict"` in the scenario TOML). `--host live` (default) runs against the full live host; `--host bridge-strict` fails when the plugin requires an optional capability that `ActiveBridgeContext` currently returns `None` for, surfacing bridge parity gaps. Inline actions support `join <player>`, `cmd <player> <command>`, `console_cmd <command>`, `op <player>`, `perm <player> <permission>`, `tp <player> <x> <y> <z> [world]`, `place <player> <x> <y> <z> <material> [world]`, `break <player> <x> <y> <z> [world]`, `assert_block <x> <y> <z> <material> [world]`, `tick <n>`, `reload`, `crash_restart`, `assert_msg <substring>`, `assert_no_msg <substring>`, and `quit <player>`, for example `"join TestPlayer; cmd TestPlayer /hello; assert_msg Hello; place TestPlayer 64 64 0 stone; assert_block 64 64 0 stone; tick 5; quit TestPlayer"`. It prints a JSON summary with `enabled`, `disabled`, `actions_executed`, `ticks_advanced`, `command_results`, `bridge_strict_mode`, and `errors` (including failed assertions). For repeatable checks, use a declarative `.sim.toml` scenario: `sunrise-plugin sim my-plugin --scenario sim.toml`.
7. **Verify** — run the end-to-end gate: `sunrise-plugin verify my-plugin` (MCP: `verify_plugin`; takes the plugin directory, or an existing `.smod` archive). Verify runs `check` with cargo test and clippy, executes `sim.toml` when present, packs a temporary `.smod`, and inspects the archive entries (manifest, `Cargo.toml`, `Cargo.lock`, `LICENSE`, sources, cdylib).
8. **Pack** — when you need the artifact, build the native package: `sunrise-plugin pack my-plugin my-plugin.smod` (MCP: `pack_smod`).
9. **Compat** — inspect the SDK/live-host vs bridge capability matrix: `sunrise-plugin compat` (MCP: `compat_matrix`).

Never skip `check_plugin` before `pack_smod`. The bridge runs plugins via compile-time registration in the `.smod`; there is no dynamic runtime plugin loader.

## MCP server

`sunrise-plugin mcp` implements MCP protocol version `2025-06-18` (also negotiates `2024-11-05`):

- **Tools (9):** `scaffold_plugin` (accepts `variant` and `from_audit`), `lookup_capability` (contract lookup plus catalog search), `check_plugin`, `sim_plugin` (accepts `host`: `live` or `bridge-strict`), `pack_smod`, `doctor_plugin`, `verify_plugin`, `audit_java_plugin`, and `compat_matrix`. Tool results include `structuredContent` alongside human-readable text.
- **Resources:** `sunrise://skill` (this skill), `sunrise://llms.txt` (machine index), `sunrise://compat` (compatibility matrix/contract), and `sunrise://capability/{id}` (per-capability or recipe contract). The server answers `resources/list`, `resources/templates/list`, and `resources/read`.
- **Prompts (3):** `build-plugin` — guided end-to-end workflow for a new plugin; `port-java-plugin` — audit-to-scaffold-to-verify workflow for Bukkit/Paper/Folia ports; `fix-diagnostics` — iterative check/sim repair loop for failing diagnostics.
