---
name: sunrise-plugin
description: Build, check, and package Sunrise SDK 8.x plugins for vanilla Sunrise using the sunrise-plugin CLI or MCP server and the sunrise-sdk-bridge runtime.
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

```rust
if let Some(host) = ctx.server().display_host() {
    let owner = ctx.display_owner();
    // use host + owner
} else {
    ctx.logger().warn(ctx.plugin_name(), "display capability unavailable; skipping");
}
```

## Workflow

Use the `sunrise-plugin` CLI or its MCP server (`sunrise-plugin mcp`). Both expose the same pipeline:

1. **Scaffold** — create a plugin crate: `sunrise-plugin scaffold my-plugin --capabilities display,effect` (MCP: `scaffold_plugin`).
2. **Look up** — read the exact API contract for a capability before implementing it: MCP `lookup_capability` (or the CLI's capability lookup).
3. **Implement** — edit `src/lib.rs` using only SDK 8.1.2 APIs and the golden rules above.
4. **Check** — compile and validate the plugin and manifest: `sunrise-plugin check my-plugin` (MCP: `check_plugin`). Fix every diagnostic before continuing.
5. **Pack** — build the native package: `sunrise-plugin pack my-plugin my-plugin.smod` (MCP: `pack_smod`).

Never skip `check_plugin` before `pack_smod`. The bridge runs plugins via compile-time registration in the `.smod`; there is no dynamic runtime plugin loader.
