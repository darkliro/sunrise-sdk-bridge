# Sunrise Mod API -> Plugin SDK seam map

| Sunrise seam (`file:line`) | SDK trait / type | Status | Notes |
| --- | --- | --- | --- |
| `sunrise-mod-api/src/lib.rs:14` `Hooks` facade | `Plugin` + `PluginContext` | Supported | `BridgeMod` implements `Hooks`; SDK plugins run through `PluginManager`. |
| `hooks/server_tick.rs:13` `server_tick` | `Scheduler` (`TestScheduler`) | Supported | Tick phases drive the base scheduler; no per-tick SDK trait exists. |
| `hooks/register_commands.rs:44` `register_commands` | `CommandDispatcher` | Supported | Each `CommandRegistration` descriptor is adapted into a `CommandSpec`. |
| `hooks/player_logged_in.rs:15` `player_logged_in` | `EventBus` + `PlayerJoinEvent` | Supported | Join notification is republished on the SDK event bus. |
| `hooks/server_stopping.rs:24` `server_stopping` | `PluginManager` shutdown | Supported | Guarded by plugin panic isolation; SDK has no dedicated stopping event. |
| `command/types.rs:8` `CommandExecutor` | `CommandHandler` | Supported | Host borrow is scoped through `ActiveBridgeContext`. |
| `command/types.rs:16` `CommandRegistration` | `CommandSpec` | Supported | Registration split into descriptor + process-local executor. |
| `command/types.rs:106` `Command` | `CommandSpec` | Supported | Usage/argument kinds map onto SDK `ArgSpec`. |
| `world/types.rs:1622` `ServerTickPhase` | `Scheduler` tick | Supported | Start/end phases advance the scheduler tick counter. |
| `world/types.rs:1642` `LifecycleContext` | `ServerContext` | Partial | Authority/epoch/tick carried as bridge metadata only. |
| `entity/types.rs:209` `EntityRef` | `EntityRef` / `Entity` | Supported | Handle identity is preserved across the bridge. |
| `entity/types.rs:1283` `PlayerRef` | `Player` / `PlayerRef` | Supported | Player join and messaging route through SDK player handles. |
| `world/types.rs:326` `LevelRef` | `World` | Supported | Level handle resolves to the host world view. |
| `sunrise-mod-api/src/lib.rs:41` `Host` side split | `PluginHost` / `Server` | None | SDK has no compile-time client/server host split; bridge only exposes server side. |
| `command/types.rs:30` client command executor | `CommandDispatcher` | None | Bridge is server-side (`side = "server"`); client executors are out of scope. |
| `built.rs:239` borrowed call-scoped views | SDK snapshot types | None | Borrowed native views cannot escape the callback; no SDK equivalent. |
