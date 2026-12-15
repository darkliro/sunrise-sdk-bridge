# Sunrise SDK Bridge

A native `side = "server"` bridge mod for vanilla Sunrise built on `sunrise-mod-api`. It runs Sunrise SDK 8.x plugins on vanilla Sunrise, ships a turnkey `.smod` starter, and includes an agent toolkit: the `sunrise-plugin` CLI and MCP server plus a portable `SKILL.md`.

## What it includes

- **Bridge mod** — adapts `sunrise-mod-api` server hooks to the Sunrise Plugin SDK 8.x host traits, with owner-bound capability access.
- **`.smod` starter** — a ready-to-build plugin template and packaging flow.
- **Agent toolkit** — `sunrise-plugin scaffold`, `lookup`, `check`, `sim`, and `pack` commands, an MCP server (`sunrise-plugin mcp`), and [skills/sunrise-plugin/SKILL.md](skills/sunrise-plugin/SKILL.md).

## 3-command quickstart

```sh
cargo install --git https://github.com/darkliro/sunrise-sdk-bridge sunrise-plugin-cli
sunrise-plugin scaffold my-plugin --capabilities display,effect
sunrise-plugin check my-plugin
sunrise-plugin sim my-plugin --actions "join TestPlayer; tick 5; quit TestPlayer"
sunrise-plugin pack my-plugin my-plugin.smod
```

Precompiled `sunrise-plugin` binaries for Linux, macOS (Intel and Apple Silicon), and Windows are published on [GitHub Releases](https://github.com/darkliro/sunrise-sdk-bridge/releases). Alternatively, install from source with `cargo install --git https://github.com/darkliro/sunrise-sdk-bridge sunrise-plugin-cli`.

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

It exposes five tools: `scaffold_plugin`, `lookup_capability`, `check_plugin`, `sim_plugin`, and `pack_smod`. Also point the agent at [skills/sunrise-plugin/SKILL.md](skills/sunrise-plugin/SKILL.md) and [llms.txt](llms.txt) for the SDK 8.1.2 rules, capability table, and workflow.

## Bridge scope and build note

The bridge registers SDK plugins at compile time through `sunrise-mod-api`; it is not a dynamic drop-in plugin loader. Packaging produces a `.smod` for the bridge, and adding or changing an SDK plugin means rebuilding that mod.

Building the bridge crate itself requires a local upstream `sunrise` checkout, because its dependencies (`sunrise-mod-api` and the dev-dependencies) are configured as local path references. CI therefore validates only the standalone `sunrise-plugin-cli` crate.
