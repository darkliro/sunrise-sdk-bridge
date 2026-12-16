# Sunrise Plugin Starter

A minimal Clean-room Sunrise plugin starter with a console command and a player join listener. It contains zero upstream Java code: all behavior is original Rust written against the Sunrise Plugin SDK.

## Files

- `src/lib.rs` — plugin entry point, command handler, join listener, and tests.
- `sunrise-mod.toml` — plugin manifest (`api = "0.2"`, server side, `registries` capability, native 26.3 / Sunrise pin).
- `Cargo.toml` — crate configuration pinned to SDK tag `v8.1.2`.
- `sim.toml` — runnable simulation scenario covering join, command, assertion, and quit.
- `LICENSE` — MIT license.

## Behavior

On enable, the plugin reads `config.txt` through the host `ConfigStore`, falling back to `Welcome to Sunrise!` and writing the default when missing. It registers `/plugin_starter <text>`, which replies with the configured greeting followed by your text, and sends a welcome message when a player joins. On disable it removes its `state.txt` marker through the `ConfigStore`.

## Checks

```sh
sunrise-plugin check .
sunrise-plugin sim . --scenario sim.toml
sunrise-plugin verify .
```
