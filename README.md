# Sunrise SDK Bridge

A native `side = "server"` bridge mod for vanilla Sunrise built on `sunrise-mod-api`. It runs Sunrise SDK 8.x plugins on vanilla Sunrise, ships a turnkey `.smod` starter, and includes an agent toolkit: the `sunrise-plugin` CLI and MCP server plus a portable `SKILL.md`.

## What it includes

- **Bridge mod** — adapts `sunrise-mod-api` server hooks to the Sunrise Plugin SDK 8.x host traits, with owner-bound capability access.
- **`.smod` starter** — a ready-to-build plugin template and packaging flow.
- **Agent toolkit** — `sunrise-plugin` v0.2.0 with `scaffold`, `lookup`, `check`, `sim`, and `pack` commands, an MCP server (`sunrise-plugin mcp`), and [skills/sunrise-plugin/SKILL.md](skills/sunrise-plugin/SKILL.md).

## 3-command quickstart

```sh
cargo install --git https://github.com/darkliro/sunrise-sdk-bridge sunrise-plugin-cli
sunrise-plugin scaffold my-plugin --capabilities display,effect
sunrise-plugin check my-plugin
sunrise-plugin sim my-plugin --actions "join TestPlayer; cmd TestPlayer /hello; assert_msg Hello; place TestPlayer 0 64 0 stone; break TestPlayer 0 64 0; tick 5; quit TestPlayer"
sunrise-plugin pack my-plugin my-plugin.smod
```

Precompiled `sunrise-plugin` binaries for Linux, macOS (Intel and Apple Silicon), and Windows are published on [GitHub Releases](https://github.com/darkliro/sunrise-sdk-bridge/releases). Alternatively, install from source with `cargo install --git https://github.com/darkliro/sunrise-sdk-bridge sunrise-plugin-cli`.

## Production recipes and simulation

Alongside the 11 SDK 8.1.2 capabilities, `lookup` and MCP `lookup_capability` expose three production recipes:

- `sunrise-plugin lookup multitick_scheduler` — store `FoliaOwner` + `FoliaTaskId` and cancel repeating tasks in `on_disable`.
- `sunrise-plugin lookup crash_safe_persistence` — atomic `.tmp` + `sync_all()` + `rename()` with dirty tracking, `PlayerQuitEvent` flush, and `on_disable` flush.
- `sunrise-plugin lookup world_uuid_guard` — resolve `WorldUuid` with `ChunkWorldHost::world_uuid` and `WorldUuid::for_world_id` fallback, pre-validate before writes, and clear in `on_disable`.

`sunrise-plugin sim` scripts accept `join`, `cmd`, `place <player> <x> <y> <z> <material> [world]`, `break <player> <x> <y> <z> [world]`, `tick`, `assert_msg <substring>`, and `quit` actions.

## AI coding agent setup

Add the `sunrise-plugin` MCP server to your agent's MCP config:

```json
{
  "mcpServers": {
    "sunrise-plugin": {
      "command": "sunrise-plugin",
      "args": ["mcp"]
    }
  }
}
```

It exposes five tools: `scaffold_plugin`, `lookup_capability`, `check_plugin`, `sim_plugin`, and `pack_smod`. Also point the agent at [skills/sunrise-plugin/SKILL.md](skills/sunrise-plugin/SKILL.md) and [llms.txt](llms.txt) for the SDK 8.1.2 rules, capability table, production recipes, and workflow.

## Lookup catalog (v0.2.0)

- Capabilities: `batch`, `chunk_world`, `display`, `inventory_tx`, `network`, `hologram`, `effect`, `custom_entity`, `advancement`, `loot`, `enchantment`.
- Production recipes: `multitick_scheduler`, `crash_safe_persistence`, `world_uuid_guard` (query each with `sunrise-plugin lookup <name>` or MCP `lookup_capability`).
- `sim` actions: `join`, `cmd`, `place`, `break`, `tick`, `assert_msg`, `quit`.

## Bridge scope and build note

The bridge registers SDK plugins at compile time through `sunrise-mod-api`; it is not a dynamic drop-in plugin loader. Packaging produces a `.smod` for the bridge, and adding or changing an SDK plugin means rebuilding that mod.

Building the bridge crate itself requires a local upstream `sunrise` checkout, because its dependencies (`sunrise-mod-api` and the dev-dependencies) are configured as local path references. CI therefore validates only the standalone `sunrise-plugin-cli` crate.
