# Sunrise SDK Bridge

A native `side = "server"` bridge mod for vanilla Sunrise built on `sunrise-mod-api`. It targets upstream `sunrise-org/sunrise` `2e72a24a` and ships the `sunrise-plugin` v0.9.3 CLI and MCP server plus a portable `SKILL.md` agent toolkit for building, checking, simulating, benchmarking, verifying, installing, and packaging Sunrise SDK `v8.2.0` plugins as `.smod` artifacts.

## What's new in v0.9.3

- **Completed capability hosts** — `advancement` (custom registration and criterion grant/revoke with native flush), `chunk_world` (native level `WorldId`/`WorldUuid` sync), `hologram` (per-player visibility tracking and flush), and `network` (queued player transfers flushed through the native `/transfer` command) are fully wired; all 11 capability hosts and 7 production recipes report `bridge_status: "supported"`.

- **43-plugin combined soak & crash-restart** — all 43 catalog plugins run simultaneously in a single `BridgeRuntime` at `p50 = 1.34 ms` / `p99 = 2.04 ms` MSPT with 0 dropped events and 0 panics, including abrupt drop + reload recovery; see [docs/SOAK_43_PLUGINS.md](docs/SOAK_43_PLUGINS.md).
- **Upstream Sunrise `main` (`2e72a24a`)** — full adaptation to the merged core-triad engine (`PlayerBodyRef`, `EntityId`/`Incarnation`, `LevelWriteError::Unsettled`/`InvalidStack`), **69/69 bridge tests passing** (47 unit + 22 integration, including 12-plugin simultaneous SMP soak at p50 0.293 ms / p99 0.393 ms MSPT), 0 clippy warnings.
- **Catalog installer (`sunrise-plugin install`)** — `sunrise-plugin install <name>` and `sunrise-plugin install --list` pull verified `.smod` releases from the 18-plugin [`darkliro/sunrise-plugins`](https://github.com/darkliro/sunrise-plugins) catalog (SHA-256 + `verify_smod` check).
- **Registry v2 scaffolding** — `sunrise-plugin scaffold` now emits `page.toml` and `.github/workflows/sunrise-release.yml` (`sunrise-org/sunrise-mods/.github/workflows/release.yml@release-v1`) out of the box for [`https://playsunrise.net/mods`](https://playsunrise.net/mods) and Sunrise Launcher Discover.
- **313/313 CLI tests passing** on `+1.88.0` (`fmt` + `clippy -D warnings` clean).

## Earlier highlights (v0.7.0)

- **Performance benchmark (`bench`)** — generates and runs a temporary 20 TPS (50 ms cadence) harness that dispatches real EventBus events and commands, then reports MSPT p50/p95/p99/max, `vm_hwm_mib`, dispatch/drop counters, and strict `<` SLO assertions (`--slo-p99-ms`, `--slo-max-ms`).
- **Java port slicing (`port-slice`)** — extracts atomic scheduled-task, command, and event-handler slices with exact Java source lines, imports, config keys, SQL tables, permissions, Sunrise SDK targets, dependency order, and optional `--out-dir`/`--markdown` artifacts.
- **Performance AST rules** — strict `syn` checks now flag `E_PERF_LOCK_IN_LOOP` (lock acquisition inside lifecycle loops) and `E_PERF_DB_OPEN_IN_TICK` (database connection opens in tick/handler scopes; `Connection::open` remains allowed in `on_enable`/`on_load`).
- **Expanded catalog** — now 18 entries: 11 host capabilities plus 7 production recipes (adding `async_off_tick_planning`, `tick_budget_slicing`, `dedicated_sqlite_wal_conn`, and `chunked_purge`).
- **Behavioral oracle scenarios** — `oracle_gen` emits multi-case `sim.toml` oracle files with `permission_denied`, `permission_granted`, `lifecycle_reload`, and `crash_persistence` cases.
- **MCP v2.1** — 12 tools (adding `bench_plugin` and `extract_port_slices`), 4 prompts (adding `port-business-logic`), and 21 resources (`3 + 18`), with `outputSchema`, tool annotations, and bounded `mcp_budget` responses.

## What it includes

- **Bridge mod** — adapts 77 `sunrise-mod-api` server `Hooks` methods across seven event domains (`player`, `server`, `block`, `entity`, `inventory`, `world`, `combat`) to the Sunrise Plugin SDK 8.x host traits, with a reentrancy-safe `BridgeRuntime`, persistent `FileConfigStore`, `BridgePermissionProvider`, `BridgeFoliaScheduler`, all 11 SDK capability hosts, typed bidirectional commands, and a `.smod` archive validator/source-build loader. The wired surface and remaining gaps are documented in [docs/SEAM-MAP.md](docs/SEAM-MAP.md).
- **`.smod` starter** — a turnkey plugin template and packaging/verification flow.
- **Agent toolkit** — `sunrise-plugin` v0.9.3 with `doctor`, `install`, `scaffold` (`--variant`, `--from-audit`, `--java-dir`), `lookup` (including `--search`), `check` (`--cargo`), `sim` (Sim v3, `--host live|bridge-strict`, inline actions and declarative `.sim.toml` scenarios with `[[cases]]`), `bench`, `port-slice`, `verify`, `pack`, `audit-java` (`--markdown`), `compat`, and `mcp` (protocol `2025-06-18`).
- **Portable skill** — [skills/sunrise-plugin/SKILL.md](skills/sunrise-plugin/SKILL.md).

## Quickstart

Download a pre-built `sunrise-plugin` binary for Linux, macOS (Intel and Apple Silicon), or Windows from [GitHub Releases](https://github.com/darkliro/sunrise-sdk-bridge/releases), or install from source:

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

## Launcher source-build contract

A plugin is launcher-ready and packable only when all of these hold (`doctor <plugin_dir>`, `check`, `pack`, `verify`, and `.smod` archive inspection enforce them):

- **Manifest (`sunrise-mod.toml`)** — strict API 0.2 schema with no unknown fields: `id` matches `[a-z0-9_]{1,64}` and is not a reserved Windows device name, non-empty `name`, `version`, and `license` (for example `license = "MIT"`), `api = "0.2"`, `side = "server"`, `capabilities = ["registries"]` exactly (no other values), and a non-empty `[native]` table with non-empty `game` (for example `"26.3"`) and an exact 40-character lowercase hex `sunrise` revision. Optional `mixins` must also be a 40-hex lowercase revision.
- **Cargo pin** — `Cargo.toml` must use `sunrise-plugin-sdk = { git = "https://github.com/darkliro/sunrise-plugin-sdk", tag = "v8.2.0" }` with a non-empty `git` URL and exact `tag = "v8.2.0"`. Zero `path =` dependencies are allowed in `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`, target-specific tables, or `[workspace.dependencies]`. Require `rust-version = "1.88"` or newer and `[lib] crate-type` including `cdylib` (scaffolds use `["cdylib", "rlib"]`).
- **Lockfile** — `Cargo.lock` is present, valid TOML, and contains a `sunrise-plugin-sdk` package entry. Generate it with `cargo generate-lockfile` or `cargo build --lib` before `check`/`pack`/`verify`.
- **License** — a root `LICENSE` file exists, contains at least 32 non-whitespace characters, and carries no placeholder markers (`todo`, `tbd`, `placeholder`). Alternative filenames such as `LICENSE.md` do not satisfy the launcher check.
- **Clean-room README** — a root `README.md` exists and states that the implementation is `Clean-room` or `clean room` and includes the exact phrase `zero upstream Java code`.
- **Rust AST static checks** — `src/lib.rs` must exist, parse with `syn`, and declare `#![forbid(unsafe_code)]`. The AST analyzer reports errors (never warnings that pass) for any unsafe construct (`unsafe fn`/`trait`/`impl`/block, extern blocks), and for lifecycle and handler scopes (lifecycle-named functions such as `on_*`, `handle_*`, `*_handler`, tick/enable/disable/register/join/stopping names, plus closures passed to `register_command`/`subscribe`) any `unwrap()`, `expect()`, `panic!`, `todo!`, `unimplemented!`, `unreachable!`, or blocking `std::fs`, `std::thread::sleep`, or `std::net` call — including aliased imports. Performance rules add `E_PERF_LOCK_IN_LOOP` for lock acquisition inside lifecycle loops and `E_PERF_DB_OPEN_IN_TICK` for database opens in tick/handler scopes (`Connection::open` is allowed in `on_enable`/`on_load`). `#[cfg(test)]` items are skipped; comments and string literals are ignored.
- **Archive readiness (`verify` on `.smod`)** — inspecting an existing `.smod` runs the full archive checks: required root entries (`sunrise-mod.toml`, `Cargo.toml`, `Cargo.lock`, `src/lib.rs`, `LICENSE`, `README.md`), manifest/native schema, SDK pin, lockfile, license, README clean-room wording, `rust-version`, `cdylib` crate type, a root cdylib artifact (`lib*.so`, `*.dylib`, or `*.dll`), and AST analysis of all `src/**/*.rs` files.

## Clean-room policy

Plugins and ports are independent Rust implementations for Sunrise SDK 8.2.0. Never copy, translate, link, or depend on upstream Java plugin code or Bukkit/Paper/CraftBukkit classes. Scaffolded plugins ship a `LICENSE` and clean-room README notice; `audit-java` maps Java concepts to SDK equivalents and flags NMS/CraftBukkit internals as unsupported blockers rather than translating them.

## CLI commands (v0.9.3)

- `sunrise-plugin doctor [path]` — check the local toolchain (rustc >= 1.88 and cargo) and, when given a plugin directory, its launcher readiness.
- `sunrise-plugin scaffold [name] [--out <dir>] [--capabilities <csv>] [--variant minimal|standard|storage] [--from-audit <audit.json> | --java-dir <java_dir>]` — create a plugin crate. `--variant` selects the starter (`minimal`, `standard`, or `storage` with dirty-tracked `ConfigStore` persistence using temp-file + rename atomic writes, without `sync_all`/directory fsync); `--from-audit` derives the name, capabilities, and variant from an `audit-java` JSON report (override with `--variant`/`--capabilities`); `--java-dir` audits a Java plugin inline and generates the migration crate (mutually exclusive with `--from-audit`). `name` is optional with `--from-audit`/`--java-dir`.
- `sunrise-plugin lookup <capability|recipe|list> | --search <query>` — read an API contract, list the catalog, or search capabilities/recipes by keyword.
- `sunrise-plugin check <dir> [--cargo]` — statically validate sources with strict `syn` AST checks, manifest, `Cargo.toml`, lockfile, LICENSE/README, and launcher readiness; `--cargo` also runs `cargo test` and `cargo clippy --all-targets -- -D warnings`.
- `sunrise-plugin sim <dir> [--scenario <file.sim.toml>] [--plugin-type <StructName>] [--actions "<script>"] [--host live|bridge-strict]` — boot the plugin in a temporary in-process harness (Sim v3). `--host live` (default) uses the full live host; `--host bridge-strict` enables the bridge-parity strict mode. Scenario files support `plugin_type`, `actions`, `host`, `timeout_secs`, or multi-case `[[cases]]`.
- `sunrise-plugin bench <plugin_dir> [--ticks N] [--events-per-tick N] [--slo-p99-ms F] [--slo-max-ms F] [--release]` — generate and run a temporary 20 TPS / 50 ms cadence harness that dispatches real EventBus events and commands and reports MSPT p50/p95/p99/max, `vm_hwm_mib`, dispatch/drop counters, and strict `<` SLO assertions (`mspt_p99_ms < slo_p99_ms`, `mspt_max_ms < slo_max_ms`, zero dropped ticks or harness errors). Defaults: 200 ticks, 16 events per tick, p99 45 ms, max 50 ms.
- `sunrise-plugin port-slice <java_dir> [--out-dir <dir>] [--markdown]` — extract atomic `scheduled_task`, `command`, and `event_handler` slices with exact Java source lines, imports, config keys, SQL tables, permissions, Sunrise SDK targets, dependency order, and target files; `--out-dir` writes `port-slices.json`, `PORT_SLICES.md`, and per-slice Markdown files, and `--markdown` prints the plan.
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

The Bukkit/Paper/Folia → Sunrise SDK 8.2.0 mapping table lives in [skills/sunrise-plugin/SKILL.md](skills/sunrise-plugin/SKILL.md#bukkitpaperfolia--sunrise-sdk-820-migration-cookbook). In particular, Bukkit `PersistentDataContainer` / `NamespacedKey` / `PersistentDataType` maps to `sunrise_plugin_sdk::pdc::{PersistentDataContainer, NamespacedKey, PdcValue}` via `Entity::pdc` / `Player::pdc` with typed `PdcValue` entries — not to `NbtCompound` (raw NBT containers map to `NbtCompound` + `crash_safe_persistence`).

Audit-driven scaffolds (`--from-audit` or `--java-dir`) generate typed Rust modules from the report:

- `src/config.rs` + `resources/config.toml` when a config schema was extracted (adds `serde` with `derive` and `toml` dependencies).
- `src/commands.rs` when commands were declared (CommandSpec with aliases, usage, permissions).
- `src/events.rs` when `@EventHandler` methods were found (unsupported events emit `codegen.event_unsupported` warning diagnostics).
- `src/storage.rs` when SQL tables were extracted (adds `rusqlite` with `bundled` feature and no default features).
- `sim.toml`, generated by `oracle_gen` as a multi-case behavioral oracle tailored to the migration spec: `permission_denied` and `permission_granted` cases for permission-gated commands (or `command_smoke_<name>` when no permission is declared), a `lifecycle_reload` case, and a `crash_persistence` case when SQL tables or the `storage` variant are present.

## Java migration workflow

1. `sunrise-plugin audit-java java-plugin --markdown` — inspect commands, permissions, events, scheduler, storage, NMS blockers, and a migration plan.
2. `sunrise-plugin port-slice java-plugin --markdown` (optionally `--out-dir port-slices`) — break the business logic into ordered atomic scheduled-task, command, and event-handler slices with source lines, imports, config keys, SQL tables, permissions, SDK targets, and dependencies.
3. `sunrise-plugin audit-java java-plugin > audit.json` — keep the JSON report for scaffolding.
4. `sunrise-plugin scaffold my-plugin --from-audit audit.json` (or `--from-audit audit.json --variant minimal|standard|storage`, or inline `sunrise-plugin scaffold my-plugin --java-dir java-plugin`) — generate a starter with recommended capabilities, codegen modules, behavioral oracle `sim.toml`, and variant.
5. `cargo generate-lockfile` in the new crate, then `sunrise-plugin check my-plugin`, `sunrise-plugin sim my-plugin --host bridge-strict`, `sunrise-plugin bench my-plugin`, and `sunrise-plugin verify my-plugin`.

## Production recipes and simulation

Alongside the 11 SDK 8.2.0 host capabilities, `lookup` and MCP `lookup_capability` expose 7 production recipes (18 catalog entries total):

- `sunrise-plugin lookup multitick_scheduler` — store `FoliaOwner` + `FoliaTaskId` and cancel repeating tasks in `on_disable`.
- `sunrise-plugin lookup crash_safe_persistence` — `ConfigStore::load_raw`/`save_raw` with dirty tracking, `PlayerQuitEvent` flush, and `on_disable` flush. `FileConfigStore` writes atomically via a temporary file + `rename()` without `sync_all` or directory fsync, so it avoids torn writes on process crash but does not provide power-loss durability.
- `sunrise-plugin lookup world_uuid_guard` — resolve `WorldUuid` with `ChunkWorldHost::world_uuid` and `WorldUuid::for_world_id` fallback, pre-validate before writes, and clear in `on_disable`.
- `sunrise-plugin lookup async_off_tick_planning` — plan expensive work on a dedicated `std::thread::spawn` worker fed by an `mpsc::channel`, drain finished plans with `Receiver::try_recv` on the tick, and join the worker in `on_disable`.
- `sunrise-plugin lookup tick_budget_slicing` — bound each tick's apply work with `Instant::now` and resume chunked work on the next tick instead of stalling the server; clear pending work in `on_disable`.
- `sunrise-plugin lookup dedicated_sqlite_wal_conn` — open separate writer and reader `rusqlite::Connection` handles in `on_enable` with WAL journal mode and NORMAL synchronous, keeping database opens off the tick path and checkpointing in `on_disable`.
- `sunrise-plugin lookup chunked_purge` — purge old rows in bounded 5,000-row `DELETE` batches with passive WAL checkpoints and `PRAGMA journal_size_limit = 67108864`.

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

The MCP server (protocol `2025-06-18`, also negotiating `2024-11-05`; **MCP v2.1**) exposes **12 tools** — `scaffold_plugin` (`variant`, `from_audit`, `java_dir`, `audit_report`), `port_java_to_scaffold` (one-step audit+scaffold with either `java_dir` or inline `audit_report` JSON object/string/path, plus optional `name`, `out_dir`, `capabilities`, `variant`), `lookup_capability` (contract lookup and search), `check_plugin`, `sim_plugin` (`host`), `bench_plugin` (`path`, `ticks`, `events_per_tick`, `slo_p99_ms`, `slo_max_ms`, `release`), `extract_port_slices` (`java_dir`, optional `out_dir`), `pack_smod`, `doctor_plugin`, `verify_plugin`, `audit_java_plugin`, and `compat_matrix`. Every tool declares an `outputSchema` and `annotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`).

Tool responses are bounded by `mcp_budget`: modern `2025-06-18` responses return a concise text summary plus a byte-bounded `structuredContent` object (32 KiB cap, with `_truncation` metadata and protected `ok`/`errors`/`checks`/`diagnostics` keys), avoiding duplication of the full payload in both text and structured content. Legacy `2024-11-05` responses omit `structuredContent` and return bounded JSON text (32 KiB). The server serves **21 resources** (`3 + 18`): `sunrise://skill`, `sunrise://llms.txt`, `sunrise://compat`, and `sunrise://capability/{id}` for each of the 18 catalog entries (answering `resources/list`, `resources/templates/list`, and `resources/read`), plus **4 prompts**: `build-plugin`, `port-java-plugin`, `port-business-logic` (slice-by-slice porting with oracle simulation and benchmark), and `fix-diagnostics`. Also point the agent at [skills/sunrise-plugin/SKILL.md](skills/sunrise-plugin/SKILL.md) and [llms.txt](llms.txt).

## Lookup catalog (v0.9.3)

- Capabilities (11): `batch`, `chunk_world`, `display`, `inventory_tx`, `network`, `hologram`, `effect`, `custom_entity`, `advancement`, `loot`, `enchantment`.
- Production recipes (7): `multitick_scheduler`, `crash_safe_persistence`, `world_uuid_guard`, `async_off_tick_planning`, `tick_budget_slicing`, `dedicated_sqlite_wal_conn`, `chunked_purge` (query each with `sunrise-plugin lookup <name>` or MCP `lookup_capability`).
- Catalog total: 11 host capabilities + 7 production recipes = 18 entries.
- Search any catalog entry with `sunrise-plugin lookup --search <query>`.
- `compat`/`compat_matrix` report `live_server_host: supported` for every capability and the `sunrise_sdk_bridge` status (all 11 capability hosts and 7 production recipes are `supported`; see [docs/SEAM-MAP.md](docs/SEAM-MAP.md)).

## Bridge runtime

The bridge mod now wires the full server runtime surface (see [docs/SEAM-MAP.md](docs/SEAM-MAP.md) for the detailed seam map):

- **Native hooks** — 77 `Hooks` methods implemented across seven event domains: `player`, `server`, `block`, `entity`, `inventory`, `world`, and `combat`. Native events are dispatched into the SDK event bus with panic isolation. Every Flow-returning cancellable hook now returns `Flow::Cancel` when the SDK event is cancelled and `Flow::Continue` otherwise, with the cancellation field written back to the native event. Observational/post-hoc native hooks (`level_unload`, `portal_create`, `player_teleported`, `entity_teleport`, `player_kicked`, `player_respawned`) do not return `Flow` and therefore cannot cancel or mutate native state. `menu_clicked` and `on_dropped_by_player` are Part hooks (`MenuPart`/`ItemPart`), not `mod_api::Hooks` trait methods; the bridge exposes them as conversion adapters in `events::inventory` (`on_menu_clicked`, `on_dropped_by_player`).
- **Capability hosts** — all 11 SDK capability hosts are wired on `ActiveBridgeContext`: `BatchHost`, `ChunkWorldHost`, `EffectHost`, `DisplayHost`, `HologramHost`, `InventoryTxHost`, `NetworkHost`, `CustomEntityHost`, `AdvancementHost`, `LootHost`, and `EnchantmentHost`. Each tracks owner generations and runs per-plugin cleanup during teardown.
- **Runtime and host services** — `BridgeRuntime` stages exclusive state ownership per callback (no global `Mutex` held across plugin callbacks), defers nested reentrant hook work with bounded depth and drop accounting, and restores state via RAII guards on unwind. `FileConfigStore` persists plugin files under the data dir with atomic temp-file + `rename()` writes using no `sync_all` or directory fsync (process-crash atomic, not power-loss durable). Admin registries (`BanList`, `Whitelist`, `OperatorList`) are bridge-local state and are not synchronized to native host lists; `BridgePermissionProvider` combines the native op level synced from `PermissionsChangedEvent` with plugin overrides; `BridgeFoliaScheduler` implements the global, region, entity, and async scheduler traits over the bridge tick clock; commands are adapted bidirectionally between native registrations and SDK `CommandSpec` handlers.
- **`.smod` pipeline** — pure-Rust archive validation (manifest schema, required files, path-traversal/symlink/zip checks, size caps) and a source-build harness loader (`prepare_source_harness`) that wires a validated plugin source tree into a standalone harness around `BridgeMod`. Archive extraction refuses symlinked destination/parent components and existing paths (no overwrite).
- **Real bridge E2E** — verified for `sunrise-perms` (commands + persisted groups), `sunrise-moderation` (commands + persisted history), `sunrise-coreprotect` (live scheduler, block hooks, SQLite WAL persistence), `sunrise-vault`, and `sunrise-essentials` (shared services, fallback, and clean teardown).

### Round 2 hardening (verified)

- **69/69 bridge tests pass** (`cargo test --all-targets` on `main`, pinned to `sunrise-org/sunrise` `2e72a24a`).
- **Folia handle drain + in-place tick** — `FoliaSchedulerHandle` submissions are drained on each tick; due tick/async/retired tasks run through `take_due_tasks`/`due.run(ctx)`/`finish_due` against the live bridge state without moving the scheduler out, with in-flight cancellation tracked and the retired-entity set bounded (`MAX_RETIRED_ENTITIES = 10_000`).
- **Non-op permissioned commands** — SDK `CommandSpec`s with permissions are exported at native permission level 0 (`mod_api::Command::new`) so the bridge permission provider decides access; the invoking player's native op level is read at dispatch time and restored afterwards. A non-op is denied unless an explicit permission override grants access.
- **Drop-on-panic suppression** — `PlayerView` and `EntityView` `Drop` implementations skip pending inventory/menu/attribute flushes while `std::thread::panicking()`, so a panicked callback cannot commit partial state. Runtime state/plugin-manager/command guards restore or clean up on unwind.
- **Batch head-of-line non-blocking** — `BridgeBatchHost::flush_to` continues draining later pending batches after a batch fails, increments `failed_batches`, and returns the first error instead of re-queueing the failing batch at the head forever.
- **Bounded `FeedbackSink`** — `BridgeFeedbackSink` caps its queue at `MAX_QUEUED_FEEDBACK = 512`, tracks `dropped_overflow`/`dropped_unsupported`/`dropped_offline`, drops unsupported events instead of retaining them indefinitely, and removes queued events for a player on logout.
- **`.smod` parent-symlink refusal** — archive extraction rejects symlinked destination or parent components at every check and uses `create_new` to refuse overwriting existing paths.

### Honest remaining gaps

- **Dynamic prebuilt `cdylib` drop-in loading** — not implemented; the `.smod` loader validates archives and uses the source-build harness path (`prepare_source_harness`) rather than dlopening prebuilt libraries.
- **Client-side SDK surface** — the bridge is server-side only (`side = "server"`); no client capability host is exposed.
- **Completed capability details** — `AdvancementHost` registers custom advancements and criteria and flushes criterion grants/revokes to native award/revoke calls; `ChunkWorldHost` synchronizes native level `WorldId`/`WorldUuid` lookups on server start and `ServerTickEnd`; `HologramHost` validates, tracks, exposes, and flushes per-player visibility overrides; `NetworkHost` queues transfer requests and flushes them through the native `/transfer` command. Chunk-load flushing, bounded pregen ticking, network message/transfer flushing, and advancement/progress buffers are driven from `ServerTickEnd`.

## Native-mod contract (Sunrise `2e72a24a`)

- A native code mod names the pinned SDK by path: `sunrise-mod-api = { path = ".sunrise/sdk/api/crates/sunrise-mod-api" }`. Git, version, alternate registry and other path forms are refused by the native build.
- `#[mod_api::sunrise_mod] impl Hooks` must stay at the crate root (`src/lib.rs`): `sunrise-native-build` generates an entry module that replaces `mod_0::` with `crate::` and calls `crate::hooks`.
- `src/lib.rs` uses `#![deny(unsafe_code)]` instead of `forbid` because the generated native entry carries `#[allow(unsafe_code)]` around upstream's `#[unsafe(no_mangle)]` exports. First-party bridge, CLI and template code still has zero `unsafe` blocks and zero `#[allow(unsafe_code)]` attributes, enforced by `crates/sunrise-plugin-cli/tests/zero_unsafe_guard.rs`.
- Native mod `Cargo.toml` files must not declare `[patch]`, `[replace]` or `[workspace]`; `sunrise-plugin check` and the launcher reject them.
- `sunrise-plugin server-build --emit-project` writes a `2e72a24a` server layout: sectioned `server.toml` (`[server]`, `[world]`, `[properties]`, `[engine]`), a `sunrise-mods/` directory and `sunrise-mods.txt` with `mod.<id>:true` enable lines.

## Build note

Building the bridge crate itself fetches `sunrise-mod-api` from the pinned `sunrise-org/sunrise` git revision (`2e72a24a7af396ec5b283b727dcf5942c5398c6c`); its dev-dependencies use local sibling checkouts. CI validates the standalone `sunrise-plugin-cli` crate, including a launcher-readiness smoke test that scaffolds a temporary plugin and runs `doctor` + `check` on it.
