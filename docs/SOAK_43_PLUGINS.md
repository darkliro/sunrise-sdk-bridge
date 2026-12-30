# 43-Plugin Combined Soak & Crash-Restart Report

- **Date**: 2026-12-30
- **Bridge version**: `0.9.3` (commit `c0b3402`)
- **SDK version**: `v8.2.0`
- **Test harness**: [`tests/soak_43_plugins.rs`](../tests/soak_43_plugins.rs)
- **Command**: `CARGO_BUILD_JOBS=2 cargo test --test soak_43_plugins -- --nocapture`

## Summary

All **43 / 43** catalog plugins (22 standalone + 21 `sunrise-plugins` workspace crates) loaded and ran simultaneously inside a single `BridgeRuntime` with confined per-plugin temporary data directories.

| Metric | Soak (220 ticks) | Post-crash reload (20 ticks) | Budget / Target |
| --- | --- | --- | --- |
| Plugins enabled | **43 / 43** | **43 / 43** | 43 / 43 |
| Tick latency `p50` | **1.3399 ms** | **0.8623 ms** | < 50 ms |
| Tick latency `p95` | **1.7609 ms** | **1.2635 ms** | < 50 ms |
| Tick latency `p99` | **2.0405 ms** | **1.7613 ms** | < 50 ms |
| Tick latency `max` | **2.8467 ms** | — | < 50 ms |
| Dropped events | **0** | **0** | 0 |
| Isolated panics | **0** | **0** | 0 |

## ServiceRegistry Verification

Verified by `Arc` identity across the combined runtime:
- `VaultRegistry`
- `PermsService`
- `PapiService`
- `ModerationService`
- `CoreProtectService`

## Command & Alias Collisions (12 detected, 0 blocking)

Resolved via opt-in `CommandConflictPolicy::SkipDuplicates` (SDK default `Reject` unchanged):
- `sunrise-vault` keeps `bal` / `balance`, `pay`, `eco` (duplicates skipped from `sunrise-essentials`).
- `sunrise-moderation` keeps `ban`, `tempban`, `unban`, `mute`, `unmute`, `kick` (duplicates skipped from `sunrise-essentials`).
- `sunrise-chat` keeps `msg` (`m`), `reply` (`r`), `ignore` (duplicates skipped from `sunrise-essentials`).

## Crash-Restart Verification

The first `BridgeRuntime` was dropped abruptly without graceful shutdown, then all **43 / 43** plugins were reloaded from the same confined data directory:
- All 43 plugins re-enabled cleanly with identical command/conflict sets.
- 20 post-restart ticks completed with `p99 = 1.7613 ms`, `dropped = 0`, `panics = 0`, followed by clean shutdown.
