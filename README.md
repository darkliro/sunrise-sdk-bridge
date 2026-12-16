# Sunrise SDK Bridge

A native `side = "server"` bridge mod for vanilla Sunrise built on `sunrise-mod-api`. It ships the `sunrise-plugin` CLI and MCP server plus a portable `SKILL.md` agent toolkit for building, checking, simulating, verifying, and packaging Sunrise SDK 8.1.2 plugins as `.smod` artifacts.

## What it includes

- **Bridge mod** — adapts `sunrise-mod-api` server hooks to the Sunrise Plugin SDK 8.x host traits. The currently wired surface is documented honestly in [docs/SEAM-MAP.md](docs/SEAM-MAP.md).
- **`.smod` starter** — a turnkey plugin template and packaging/verification flow.
- **Agent toolkit** — `sunrise-plugin` v0.5.0 with `doctor`, `scaffold` (`--variant`, `--from-audit`), `lookup` (including `--search`), `check` (`--cargo`), `sim` (`--host live|bridge-strict`, inline actions and declarative `.sim.toml` scenarios), `verify`, `pack`, `audit-java` (`--markdown`), `compat`, and `mcp` (protocol `2025-06-18`).
- **Portable skill** — [skills/sunrise-plugin/SKILL.md](skills/sunrise-plugin/SKILL.md).

## Quickstart

```sh
cargo install --git https://github.com/darkliro/sunrise-sdk-bridge sunrise-plugin-cli
sunrise-plugin doctor
sunrise-plugin scaffold my-plugin --capabilities display,effect --variant standard
sunrise-plugin check my-plugin
sunrise-plugin sim my-plugin --host live --scenario sim.toml
sunrise-plugin verify my-plugin
sunrise-plugin pack my-plugin my-plugin.smod
```

Precompiled `sunrise-plugin` binaries for Linux, macOS (Intel and Apple Silicon), and Windows are published on [GitHub Releases](https://github.com/darkliro/sunrise-sdk-bridge/releases). Alternatively, install from source with `cargo install --git https://github.com/darkliro/sunrise-sdk-bridge sunrise-plugin-cli`.

## Launcher source-build contract

A plugin is launcher-ready and packable only when all of these hold (`doctor <plugin_dir>`, `check`, `pack`, and `verify` enforce them):

- **SDK source-build pin** — `Cargo.toml` must use `sunrise-plugin-sdk = { git = "https://github.com/darkliro/sunrise-plugin-sdk", tag = "v8.1.2" }`. Never use `path =`; require `rust-version = "1.88"` or newer and declare `[lib] crate-type = ["cdylib", "rlib"]`.
- **Manifest** — `sunrise-mod.toml` validates with `side = "server"`, `api = "0.2"`, and a non-empty `[native]` table (for example `game = "26.3"` and the target `sunrise` revision).
- **License** — a `LICENSE` file exists at the plugin root (`LICENSE`, `LICENSE.md`, `LICENSE-MIT`, or `LICENSE-APACHE`).
- **Lockfile** — `Cargo.lock` is present before packing; run `cargo generate-lockfile` or `cargo build --lib` if it is missing.
- **No unsafe** — `src/lib.rs` declares `#![forbid(unsafe_code)]`; the SDK is zero-production-unsafe.
- **Clean lifecycle** — implement `Plugin::on_disable`, clean up owned resources, and avoid blocking `sleep`/filesystem calls on the tick thread and `unwrap`/`expect` in lifecycle code.

## Clean-room policy

Plugins and ports are independent Rust implementations for Sunrise SDK 8.1.2. Never copy, translate, link, or depend on upstream Java plugin code or Bukkit/Paper/CraftBukkit classes. Scaffolded plugins ship a `LICENSE` and clean-room README notice; `audit-java` maps Java concepts to SDK equivalents and flags NMS/CraftBukkit internals as unsupported blockers rather than translating them.

## CLI commands (v0.5.0)

- `sunrise-plugin doctor [path]` — check the local toolchain and, when given a plugin directory, its launcher readiness.
- `sunrise-plugin scaffold <name> [--out <dir>] [--capabilities <csv>] [--variant minimal|standard|storage] [--from-audit <audit.json>]` — create a plugin crate. `--variant` selects the starter (`minimal`, `standard`, or `storage` with crash-safe atomic persistence); `--from-audit` derives the name, capabilities, and variant from an `audit-java` JSON report (override with `--variant`).
- `sunrise-plugin lookup <capability|recipe|list> | --search <query>` — read an API contract, list the catalog, or search capabilities/recipes by keyword.
- `sunrise-plugin check <dir> [--cargo]` — statically validate sources, manifest, `Cargo.toml`, and launcher readiness; `--cargo` also runs `cargo test` and `cargo clippy --all-targets -- -D warnings`.
- `sunrise-plugin sim <dir> [--scenario <file.sim.toml>] [--plugin-type <StructName>] [--actions "<script>"] [--host live|bridge-strict]` — boot the plugin in a temporary in-process harness. `--host live` (default) uses the full live host; `--host bridge-strict` fails when the plugin requires an optional capability that `ActiveBridgeContext` currently returns `None` for, surfacing bridge parity gaps.
- `sunrise-plugin verify <plugin_dir|plugin.smod>` — end-to-end gate: runs `check` with cargo test/clippy, runs `sim.toml` when present, packs a temporary `.smod`, and inspects the archive (manifest, `Cargo.toml`, `Cargo.lock`, `LICENSE`, sources, cdylib). An existing `.smod` path is inspected directly.
- `sunrise-plugin pack <dir> <out.smod> [--release] [--locked]` — build the cdylib and write the `.smod` package.
- `sunrise-plugin audit-java <java_plugin_dir> [--markdown]` — audit a Java plugin directory and report findings, complexity, and a migration plan; `--markdown` renders the plan as Markdown.
- `sunrise-plugin compat` — report SDK/live-host compatibility versus `sunrise-sdk-bridge` for every capability and recipe.
- `sunrise-plugin mcp` — run the line-delimited JSON-RPC MCP server over stdio.

## Java migration workflow

1. `sunrise-plugin audit-java java-plugin --markdown` — inspect commands, permissions, events, scheduler, storage, NMS blockers, and a migration plan.
2. `sunrise-plugin audit-java java-plugin > audit.json` — keep the JSON report for scaffolding.
3. `sunrise-plugin scaffold my-plugin --from-audit audit.json` — generate a starter with recommended capabilities and variant (or pass `--variant minimal|standard|storage` to override).
4. `sunrise-plugin check my-plugin`, `sunrise-plugin sim my-plugin --host bridge-strict`, then `sunrise-plugin verify my-plugin`.

The Bukkit/Paper/Folia → Sunrise SDK 8.1.2 mapping table lives in [skills/sunrise-plugin/SKILL.md](skills/sunrise-plugin/SKILL.md#bukkitpaperfolia--sunrise-sdk-812-migration-cookbook).

## Production recipes and simulation

Alongside the 11 SDK 8.1.2 capabilities, `lookup` and MCP `lookup_capability` expose three production recipes:

- `sunrise-plugin lookup multitick_scheduler` — store `FoliaOwner` + `FoliaTaskId` and cancel repeating tasks in `on_disable`.
- `sunrise-plugin lookup crash_safe_persistence` — atomic `.tmp` + `sync_all()` + `rename()` with dirty tracking, `PlayerQuitEvent` flush, and `on_disable` flush.
- `sunrise-plugin lookup world_uuid_guard` — resolve `WorldUuid` with `ChunkWorldHost::world_uuid` and `WorldUuid::for_world_id` fallback, pre-validate before writes, and clear in `on_disable`.

`sunrise-plugin sim` scripts accept `join`, `cmd`, `console_cmd`, `op`, `perm`, `tp`, `place`, `break`, `assert_block`, `tick`, `reload`, `crash_restart`, `assert_msg`, `assert_no_msg`, and `quit` actions. Scenarios in `sim.toml` support `plugin_type`, `actions`, `host = "live" | "bridge-strict"`, and `timeout_secs`.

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

The MCP server (protocol `2025-06-18`, also negotiating `2024-11-05`) exposes nine tools — `scaffold_plugin` (`variant`, `from_audit`), `lookup_capability` (contract lookup and search), `check_plugin`, `sim_plugin` (`host`), `pack_smod`, `doctor_plugin`, `verify_plugin`, `audit_java_plugin`, and `compat_matrix` — with `structuredContent` in tool results. It serves MCP resources `sunrise://skill`, `sunrise://llms.txt`, `sunrise://compat`, and `sunrise://capability/{id}` (answering `resources/list`, `resources/templates/list`, and `resources/read`), plus three prompts: `build-plugin`, `port-java-plugin`, and `fix-diagnostics`. Also point the agent at [skills/sunrise-plugin/SKILL.md](skills/sunrise-plugin/SKILL.md) and [llms.txt](llms.txt).

## Lookup catalog (v0.5.0)

- Capabilities: `batch`, `chunk_world`, `display`, `inventory_tx`, `network`, `hologram`, `effect`, `custom_entity`, `advancement`, `loot`, `enchantment`.
- Production recipes: `multitick_scheduler`, `crash_safe_persistence`, `world_uuid_guard` (query each with `sunrise-plugin lookup <name>` or MCP `lookup_capability`).
- Search any catalog entry with `sunrise-plugin lookup --search <query>`.
- `compat`/`compat_matrix` report `live_server_host: supported` for every capability and the honest `sunrise_sdk_bridge` status (`bridge-gap`) while bridge wiring is incomplete.

## Bridge parity and build note

Live-server host tests cover the 11 optional SDK capabilities and three recipes. In the bridge mod itself, `ActiveBridgeContext` (`src/host.rs`) currently wires `server_tick` (first-tick enable and `TestScheduler` advance), `register_commands` (bidirectional native/SDK command adapters), `player_logged_in` (`PlayerJoinEvent`), and `server_stopping` (disable/cleanup). Optional capability hosts return `None`, `with_world`/`with_player` return `false`/`None`, Folia schedulers return `ScheduleError::Unsupported`, and `MemoryConfigStore` is in-memory; see [docs/SEAM-MAP.md](docs/SEAM-MAP.md). The bridge registers SDK plugins at compile time through `sunrise-mod-api`; it is not a dynamic drop-in plugin loader. Packaging produces a `.smod` for the bridge, and adding or changing an SDK plugin means rebuilding that mod.

Building the bridge crate itself requires a local upstream `sunrise` checkout, because its dependencies (`sunrise-mod-api` and the dev-dependencies) are configured as local path references. CI therefore validates the standalone `sunrise-plugin-cli` crate, including a launcher-readiness smoke test that scaffolds a temporary plugin and runs `doctor` + `check` on it.
