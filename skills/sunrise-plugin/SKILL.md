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

## Capability map

Each capability is available only when the matching `ServerContext` accessor returns `Some`; mint its owner token via the matching `PluginContext` method after that check.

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

- `multitick_scheduler` — store `FoliaOwner` + `FoliaTaskId` from `GlobalRegionScheduler::run_at_fixed_rate` and cancel with `global_scheduler_mut().cancel(&owner, task)` in `on_disable`.
- `crash_safe_persistence` — atomic `.tmp` write, `sync_all()`, and `rename()` with dirty tracking, flushing on `PlayerQuitEvent` and in `on_disable`.
- `world_uuid_guard` — resolve `WorldUuid` via `ChunkWorldHost::world_uuid` with `WorldUuid::for_world_id` fallback, pre-validate it before writes, and clear it in `on_disable`.

## Minimal compiling skeleton

If you are not using `scaffold`, start from these three files (swap `my-plugin` / `my_plugin` for your name).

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
api = "0.2"
side = "server"
capabilities = []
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

Use the `sunrise-plugin` CLI (v0.4.0) or its MCP server (`sunrise-plugin mcp`). Both expose the same pipeline:

0. **Doctor** — check your local toolchain and environment before building: `sunrise-plugin doctor` (MCP: `doctor_plugin`).
1. **Scaffold** — create a plugin crate: `sunrise-plugin scaffold my-plugin --capabilities display,effect` (MCP: `scaffold_plugin`).
2. **Look up** — read the exact API contract for a capability or recipe before implementing it. CLI: `sunrise-plugin lookup <capability|recipe|list>` (for example `sunrise-plugin lookup display`, `sunrise-plugin lookup multitick_scheduler`, `sunrise-plugin lookup crash_safe_persistence`, or `sunrise-plugin lookup world_uuid_guard`). Search the catalog by keyword with `sunrise-plugin lookup --search <query>`. MCP: `lookup_capability` with `{"capability":"display"}` (or `{"capability":"list"}`).
3. **Implement** — edit `src/lib.rs` using only SDK 8.1.2 APIs and the golden rules above.
4. **Check** — compile and validate the plugin and manifest: `sunrise-plugin check my-plugin` (MCP: `check_plugin`). Fix every diagnostic before continuing.
5. **Simulate** — boot the plugin in a temporary in-process harness and run scripted actions: `sunrise-plugin sim my-plugin` (MCP: `sim_plugin` with `{"path":"my-plugin"}`). Optional `--plugin-type <StructName>` and `--actions "<script>"`. Inline actions support `join <player>`, `cmd <player> <command>`, `place <player> <x> <y> <z> <material> [world]`, `break <player> <x> <y> <z> [world]`, `tick <n>`, `assert_msg <substring>`, and `quit <player>`, for example `"join TestPlayer; cmd TestPlayer /hello; assert_msg Hello; place TestPlayer 0 64 0 stone; break TestPlayer 0 64 0; tick 5; quit TestPlayer"`. It prints a JSON summary with `enabled`, `disabled`, `actions_executed`, `ticks_advanced`, `command_results`, and `errors` (including failed `assert_msg` checks). For repeatable checks, use a declarative `.sim.toml` scenario: `sunrise-plugin sim my-plugin --scenario sim.toml`.
6. **Pack** — build the native package: `sunrise-plugin pack my-plugin my-plugin.smod` (MCP: `pack_smod`).
7. **Verify** — validate the built plugin directory: `sunrise-plugin verify my-plugin` (MCP: `verify_plugin`; takes the plugin directory, not the `.smod`).
8. **Audit Java** — audit a Java plugin directory: `sunrise-plugin audit-java <java_plugin_dir>` (MCP: `audit_java_plugin`).
9. **Compat** — inspect SDK/API compatibility expectations: `sunrise-plugin compat`.

Never skip `check_plugin` before `pack_smod`. The bridge runs plugins via compile-time registration in the `.smod`; there is no dynamic runtime plugin loader.

## MCP server

`sunrise-plugin mcp` implements MCP protocol version `2025-06-18`:

- **Tools (8):** `scaffold_plugin`, `lookup_capability`, `check_plugin`, `sim_plugin`, `pack_smod`, `doctor_plugin`, `verify_plugin`, and `audit_java_plugin`. Tool results include `structuredContent` alongside human-readable text.
- **Resources:** `sunrise://skill` (this skill), `sunrise://llms.txt` (machine index), `sunrise://compat` (compatibility matrix/contract), and `sunrise://capability/{id}` (per-capability or recipe contract).
- **Prompt:** `build-plugin` — a guided end-to-end workflow prompt for building a new Sunrise plugin.
