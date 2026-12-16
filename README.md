# Sunrise SDK Bridge

A native `side = "server"` bridge mod for vanilla Sunrise built on `sunrise-mod-api`. It ships the `sunrise-plugin` v0.6.0 CLI and MCP server plus a portable `SKILL.md` agent toolkit for building, checking, simulating, verifying, and packaging Sunrise SDK 8.1.2 plugins as `.smod` artifacts.

## What's new in v0.6.0

- **Launcher contract enforcement** — strict `sunrise-mod.toml` API 0.2 schema, exact SDK git pin, lockfile validation, LICENSE/README checks, and real `syn` AST Rust static checks where every violation fails.
- **Java structural audit v3** — `java_syntax` and `java_project` parse Java types, methods, annotations, `plugin.yml`/`paper-plugin.yml`, Maven/Gradle layout, `config.yml`, SQL `CREATE TABLE`, and `@EventHandler` declarations; `scaffold --java-dir` runs the audit inline.
- **Typed Rust codegen** — audit-driven scaffolds can emit `src/config.rs`, `src/commands.rs`, `src/events.rs`, `src/storage.rs`, and `sim.toml` with conditional dependencies.
- **Sim v3** — fail-closed permissions (`Tristate::Undefined` by default, `grant_perm`, `deny_perm`, `assert_perm`), entities, containers, items, inventory/entity assertions, and multi-case `[[cases]]` scenarios.
- **MCP v2** — 10 tools (adding `port_java_to_scaffold`), `outputSchema`, tool annotations, and bounded `mcp_budget` responses.

## What it includes

- **Bridge mod** — adapts `sunrise-mod-api` server hooks to the Sunrise Plugin SDK 8.x host traits. The currently wired surface is documented honestly in [docs/SEAM-MAP.md](docs/SEAM-MAP.md).
- **`.smod` starter** — a turnkey plugin template and packaging/verification flow.
- **Agent toolkit** — `sunrise-plugin` v0.6.0 with `doctor`, `scaffold` (`--variant`, `--from-audit`, `--java-dir`), `lookup` (including `--search`), `check` (`--cargo`), `sim` (Sim v3, `--host live|bridge-strict`, inline actions and declarative `.sim.toml` scenarios with `[[cases]]`), `verify`, `pack`, `audit-java` (`--markdown`), `compat`, and `mcp` (protocol `2025-06-18`).
- **Portable skill** — [skills/sunrise-plugin/SKILL.md](skills/sunrise-plugin/SKILL.md).

## Quickstart

```sh
cargo install --git https://github.com/darkliro/sunrise-sdk-bridge sunrise-plugin-cli
sunrise-plugin doctor
sunrise-plugin scaffold my-plugin --capabilities display,effect --variant standard
cd my-plugin
cargo generate-lockfile
cd ..
sunrise-plugin check my-plugin
sunrise-plugin sim my-plugin --host live --scenario my-plugin/sim.toml
sunrise-plugin verify my-plugin
sunrise-plugin pack my-plugin my-plugin.smod
```

Generate `Cargo.lock` with `cargo generate-lockfile` before running `check`, `verify`, or `pack`; launcher readiness requires a valid lockfile that pins `sunrise-plugin-sdk`.

Precompiled `sunrise-plugin` binaries for Linux, macOS (Intel and Apple Silicon), and Windows are published on [GitHub Releases](https://github.com/darkliro/sunrise-sdk-bridge/releases). Alternatively, install from source with `cargo install --git https://github.com/darkliro/sunrise-sdk-bridge sunrise-plugin-cli`.

## Launcher source-build contract

A plugin is launcher-ready and packable only when all of these hold (`doctor <plugin_dir>`, `check`, `pack`, `verify`, and `.smod` archive inspection enforce them):

- **Manifest (`sunrise-mod.toml`)** — strict API 0.2 schema with no unknown fields: `id` matches `[a-z0-9_]{1,64}` and is not a reserved Windows device name, non-empty `name`, `version`, and `license` (for example `license = "MIT"`), `api = "0.2"`, `side = "server"`, `capabilities = ["registries"]` exactly (no other values), and a non-empty `[native]` table with non-empty `game` (for example `"26.3"`) and an exact 40-character lowercase hex `sunrise` revision. Optional `mixins` must also be a 40-hex lowercase revision.
- **Cargo pin** — `Cargo.toml` must use `sunrise-plugin-sdk = { git = "https://github.com/darkliro/sunrise-plugin-sdk", tag = "v8.1.2" }` with a non-empty `git` URL and exact `tag = "v8.1.2"`. Zero `path =` dependencies are allowed in `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`, target-specific tables, or `[workspace.dependencies]`. Require `rust-version = "1.88"` or newer and `[lib] crate-type` including `cdylib` (scaffolds use `["cdylib", "rlib"]`).
- **Lockfile** — `Cargo.lock` is present, valid TOML, and contains a `sunrise-plugin-sdk` package entry. Generate it with `cargo generate-lockfile` or `cargo build --lib` before `check`/`pack`/`verify`.
- **License** — a root `LICENSE` file exists, contains at least 32 non-whitespace characters, and carries no placeholder markers (`todo`, `tbd`, `placeholder`). Alternative filenames such as `LICENSE.md` do not satisfy the launcher check.
- **Clean-room README** — a root `README.md` exists and states that the implementation is `Clean-room` or `clean room` and includes the exact phrase `zero upstream Java code`.
- **Rust AST static checks** — `src/lib.rs` must exist, parse with `syn`, and declare `#![forbid(unsafe_code)]`. The AST analyzer reports errors (never warnings that pass) for any unsafe construct (`unsafe fn`/`trait`/`impl`/block, extern blocks), and for lifecycle and handler scopes (lifecycle-named functions such as `on_*`, `handle_*`, `*_handler`, tick/enable/disable/register/join/stopping names, plus closures passed to `register_command`/`subscribe`) any `unwrap()`, `expect()`, `panic!`, `todo!`, `unimplemented!`, `unreachable!`, or blocking `std::fs`, `std::thread::sleep`, or `std::net` call — including aliased imports. `#[cfg(test)]` items are skipped; comments and string literals are ignored.
- **Archive readiness (`verify` on `.smod`)** — inspecting an existing `.smod` runs the full archive checks: required root entries (`sunrise-mod.toml`, `Cargo.toml`, `Cargo.lock`, `src/lib.rs`, `LICENSE`, `README.md`), manifest/native schema, SDK pin, lockfile, license, README clean-room wording, `rust-version`, `cdylib` crate type, a root cdylib artifact (`lib*.so`, `*.dylib`, or `*.dll`), and AST analysis of all `src/**/*.rs` files.

## Clean-room policy

Plugins and ports are independent Rust implementations for Sunrise SDK 8.1.2. Never copy, translate, link, or depend on upstream Java plugin code or Bukkit/Paper/CraftBukkit classes. Scaffolded plugins ship a `LICENSE` and clean-room README notice; `audit-java` maps Java concepts to SDK equivalents and flags NMS/CraftBukkit internals as unsupported blockers rather than translating them.

## CLI commands (v0.6.0)

- `sunrise-plugin doctor [path]` — check the local toolchain (rustc >= 1.88 and cargo) and, when given a plugin directory, its launcher readiness.
- `sunrise-plugin scaffold [name] [--out <dir>] [--capabilities <csv>] [--variant minimal|standard|storage] [--from-audit <audit.json> | --java-dir <java_dir>]` — create a plugin crate. `--variant` selects the starter (`minimal`, `standard`, or `storage` with crash-safe atomic persistence); `--from-audit` derives the name, capabilities, and variant from an `audit-java` JSON report (override with `--variant`/`--capabilities`); `--java-dir` audits a Java plugin inline and generates the migration crate (mutually exclusive with `--from-audit`). `name` is optional with `--from-audit`/`--java-dir`.
- `sunrise-plugin lookup <capability|recipe|list> | --search <query>` — read an API contract, list the catalog, or search capabilities/recipes by keyword.
- `sunrise-plugin check <dir> [--cargo]` — statically validate sources with strict `syn` AST checks, manifest, `Cargo.toml`, lockfile, LICENSE/README, and launcher readiness; `--cargo` also runs `cargo test` and `cargo clippy --all-targets -- -D warnings`.
- `sunrise-plugin sim <dir> [--scenario <file.sim.toml>] [--plugin-type <StructName>] [--actions "<script>"] [--host live|bridge-strict]` — boot the plugin in a temporary in-process harness (Sim v3). `--host live` (default) uses the full live host; `--host bridge-strict` fails when the plugin requires an optional capability that `ActiveBridgeContext` currently returns `None` for. Scenario files support `plugin_type`, `actions`, `host`, `timeout_secs`, or multi-case `[[cases]]`.
- `sunrise-plugin verify <plugin_dir|plugin.smod>` — end-to-end gate: runs `check` with cargo test/clippy, runs `sim.toml` when present, packs a temporary `.smod`, and inspects the archive (manifest, `Cargo.toml`, `Cargo.lock`, `src/lib.rs` AST analysis, `LICENSE`, `README.md`, root cdylib). An existing `.smod` path runs the full archive readiness checks directly.
- `sunrise-plugin pack <dir> <out.smod> [--release] [--locked]` — build the cdylib and write the `.smod` package.
- `sunrise-plugin audit-java <java_plugin_dir> [--markdown]` — structurally audit a Java plugin directory and report findings, complexity, target-split statuses, and a migration plan; `--markdown` renders the plan as Markdown.
- `sunrise-plugin compat` — report SDK/live-host compatibility versus `sunrise-sdk-bridge` for every capability and recipe.
- `sunrise-plugin mcp` — run the line-delimited JSON-RPC 2.0 MCP server over stdio.

## Java structural audit v3 and codegen

`audit-java` (report `schema_version = 3`) combines two structural layers instead of line-only scanning:

- **`java_syntax`** — a Java lexer/parser extracting packages, imports, type declarations (`class`/`interface`/`enum`/`record`/`annotation`), fields, methods, parameters, annotations, and string literals. Parse failures are reported as `java.parse` diagnostics.
- **`java_project`** — extracts `plugin.yml`/`paper-plugin.yml` metadata (name, main, version, api-version, folia-supported, depend/softdepend/libraries, commands, permissions, aliases), detects Maven/Gradle build systems and submodules, parses `config.yml` into a config schema, extracts SQL `CREATE TABLE` schemas, and maps `@EventHandler` methods to SDK events with priority/ignoreCancelled metadata. Config parse errors are `config.parse` diagnostics.

Findings are target-split with separate `live_status` and `bridge_status` (`supported`, `recipe`, `bridge-gap`, or `unsupported`), `occurrences`/`total_occurrences`, and at most 20 recorded `locations` (`location_limit = 20`); when more occur, `locations_truncated = true` and `omitted_locations` records the remainder (the Markdown plan prints a truncation line).

The Bukkit/Paper/Folia → Sunrise SDK 8.1.2 mapping table lives in [skills/sunrise-plugin/SKILL.md](skills/sunrise-plugin/SKILL.md#bukkitpaperfolia--sunrise-sdk-812-migration-cookbook). In particular, Bukkit `PersistentDataContainer` / `NamespacedKey` / `PersistentDataType` maps to `sunrise_plugin_sdk::pdc::{PersistentDataContainer, NamespacedKey, PdcValue}` via `Entity::pdc` / `Player::pdc` with typed `PdcValue` entries — not to `NbtCompound` (raw NBT containers map to `NbtCompound` + `crash_safe_persistence`).

Audit-driven scaffolds (`--from-audit` or `--java-dir`) generate typed Rust modules from the report:

- `src/config.rs` + `resources/config.toml` when a config schema was extracted (adds `serde` with `derive` and `toml` dependencies).
- `src/commands.rs` when commands were declared (CommandSpec with aliases, usage, permissions).
- `src/events.rs` when `@EventHandler` methods were found (unsupported events emit `codegen.event_unsupported` warning diagnostics).
- `src/storage.rs` when SQL tables were extracted (adds `rusqlite` with `bundled` feature and no default features).
- `sim.toml` tailored to the first generated command.

## Java migration workflow

1. `sunrise-plugin audit-java java-plugin --markdown` — inspect commands, permissions, events, scheduler, storage, NMS blockers, and a migration plan.
2. `sunrise-plugin audit-java java-plugin > audit.json` — keep the JSON report for scaffolding.
3. `sunrise-plugin scaffold my-plugin --from-audit audit.json` (or `--from-audit audit.json --variant minimal|standard|storage`, or inline `sunrise-plugin scaffold my-plugin --java-dir java-plugin`) — generate a starter with recommended capabilities, codegen modules, and variant.
4. `cargo generate-lockfile` in the new crate, then `sunrise-plugin check my-plugin`, `sunrise-plugin sim my-plugin --host bridge-strict`, and `sunrise-plugin verify my-plugin`.

## Production recipes and simulation

Alongside the 11 SDK 8.1.2 capabilities, `lookup` and MCP `lookup_capability` expose three production recipes:

- `sunrise-plugin lookup multitick_scheduler` — store `FoliaOwner` + `FoliaTaskId` and cancel repeating tasks in `on_disable`.
- `sunrise-plugin lookup crash_safe_persistence` — atomic `.tmp` + `sync_all()` + `rename()` with dirty tracking, `PlayerQuitEvent` flush, and `on_disable` flush.
- `sunrise-plugin lookup world_uuid_guard` — resolve `WorldUuid` with `ChunkWorldHost::world_uuid` and `WorldUuid::for_world_id` fallback, pre-validate before writes, and clear in `on_disable`.

Config persistence uses `ConfigStore::load_raw` and `ConfigStore::save_raw`: load plugin files through `ctx.config()` in `on_enable`, scope files to the plugin with `ScopedConfigStore::new(server.config(), &plugin)` inside callbacks, and flush dirty state on `PlayerQuitEvent` and `on_disable`. The `storage` scaffold variant demonstrates this pattern.

`sunrise-plugin sim` (Sim v3) scripts accept `join`, `cmd`, `console_cmd`, `op`, `perm` (alias `grant_perm`), `deny_perm`, `assert_perm <player> <permission> <true|false|undefined>`, `tp`, `place`, `break`, `assert_block`, `spawn_entity`, `open_container`, `give_item`, `assert_inventory`, `assert_entity_count`, `tick`, `reload`, `crash_restart`, `assert_msg`, `assert_no_msg`, and `quit`.

Permissions are fail-closed: unset nodes return `Tristate::Undefined` (not `true`), `op` sets operator state only and never grants permission nodes, and `assert_perm` checks exact `true`/`false`/`undefined`. Scenarios in `sim.toml` support `plugin_type`, `actions`, `host = "live" | "bridge-strict"`, `timeout_secs`, or repeated `[[cases]]` blocks (each with `name`, `actions`, optional `host`/`timeout_secs`; top-level host/timeout act as defaults). The result includes per-case `cases` plus `error_frames` (`case`, `action_index`, `action`, `code`, `message`, `hint`).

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

The MCP server (protocol `2025-06-18`, also negotiating `2024-11-05`) exposes **10 tools** — `scaffold_plugin` (`variant`, `from_audit`, `java_dir`, `audit_report`), `port_java_to_scaffold` (one-step audit+scaffold with either `java_dir` or inline `audit_report` JSON object/string/path, plus optional `name`, `out_dir`, `capabilities`, `variant`), `lookup_capability` (contract lookup and search), `check_plugin`, `sim_plugin` (`host`), `pack_smod`, `doctor_plugin`, `verify_plugin`, `audit_java_plugin`, and `compat_matrix`. Every tool declares an `outputSchema` and `annotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`).

Tool responses are bounded by `mcp_budget`: modern `2025-06-18` responses return a concise text summary plus a byte-bounded `structuredContent` object (32 KiB cap, with `_truncation` metadata and protected `ok`/`errors`/`checks`/`diagnostics` keys), avoiding duplication of the full payload in both text and structured content. Legacy `2024-11-05` responses omit `structuredContent` and return bounded JSON text (32 KiB). The server serves MCP resources `sunrise://skill`, `sunrise://llms.txt`, `sunrise://compat`, and `sunrise://capability/{id}` (answering `resources/list`, `resources/templates/list`, and `resources/read`), plus three prompts: `build-plugin`, `port-java-plugin`, and `fix-diagnostics`. Also point the agent at [skills/sunrise-plugin/SKILL.md](skills/sunrise-plugin/SKILL.md) and [llms.txt](llms.txt).

## Lookup catalog (v0.6.0)

- Capabilities: `batch`, `chunk_world`, `display`, `inventory_tx`, `network`, `hologram`, `effect`, `custom_entity`, `advancement`, `loot`, `enchantment`.
- Production recipes: `multitick_scheduler`, `crash_safe_persistence`, `world_uuid_guard` (query each with `sunrise-plugin lookup <name>` or MCP `lookup_capability`).
- Search any catalog entry with `sunrise-plugin lookup --search <query>`.
- `compat`/`compat_matrix` report `live_server_host: supported` for every capability and the honest `sunrise_sdk_bridge` status (`bridge-gap`) while bridge wiring is incomplete.

## Bridge parity and build note

Live-server host tests cover the 11 optional SDK capabilities and three recipes. In the bridge mod itself, `ActiveBridgeContext` (`src/host.rs`) currently wires `server_tick` (first-tick enable and `TestScheduler` advance), `register_commands` (bidirectional native/SDK command adapters), `player_logged_in` (`PlayerJoinEvent`), and `server_stopping` (disable/cleanup). Optional capability hosts return `None`, `with_world`/`with_player` return `false`/`None`, Folia schedulers return `ScheduleError::Unsupported`, and `MemoryConfigStore` is in-memory; see [docs/SEAM-MAP.md](docs/SEAM-MAP.md). The bridge registers SDK plugins at compile time through `sunrise-mod-api`; it is not a dynamic drop-in plugin loader. Packaging produces a `.smod` for the bridge, and adding or changing an SDK plugin means rebuilding that mod.

Building the bridge crate itself requires a local upstream `sunrise` checkout, because its dependencies (`sunrise-mod-api` and the dev-dependencies) are configured as local path references. CI therefore validates the standalone `sunrise-plugin-cli` crate, including a launcher-readiness smoke test that scaffolds a temporary plugin and runs `doctor` + `check` on it.
