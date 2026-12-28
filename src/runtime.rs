//! Reentrancy-safe bridge runtime: staged state cell, deferred hook queue, and panic isolation.

use std::cell::Cell;
use std::collections::VecDeque;
use std::ops::{Deref, DerefMut};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

use mod_api::{Host as ModHost, LevelHost, ServerHost};
use sunrise_plugin_sdk::manager::PluginManager;
use sunrise_plugin_sdk::permission::PermissionProvider;
use sunrise_plugin_sdk::server::MAX_DISPATCH_DEPTH;

use crate::state::BridgeState;

type DeferredAction = Box<dyn for<'a> FnOnce(&mut ActiveBridgeContext<'a>) + Send>;
type DeferFactory<'a> = Box<dyn FnOnce() -> DeferredAction + 'a>;

const BRIDGE_LOG_TARGET: &str = "sunrise-sdk-bridge";

fn log_bridge(level: u8, args: std::fmt::Arguments<'_>) {
    mod_api::__private::native_log::record(level, BRIDGE_LOG_TARGET, args, None, None);
}

pub(crate) enum BridgeHost<'a> {
    Server(&'a mut dyn ServerHost),
    Shared(&'a dyn ModHost),
    Level(&'a dyn LevelHost),
}

impl<'a> BridgeHost<'a> {
    fn reborrow<'b>(&'b mut self) -> BridgeHost<'b> {
        match self {
            BridgeHost::Server(host) => BridgeHost::Server(&mut **host),
            BridgeHost::Shared(host) => BridgeHost::Shared(&**host),
            BridgeHost::Level(level) => BridgeHost::Level(&**level),
        }
    }

    pub(crate) fn as_server_mut(&mut self) -> Option<&mut dyn ServerHost> {
        match self {
            BridgeHost::Server(host) => Some(&mut **host),
            _ => None,
        }
    }
}

thread_local! {
    // Counts checked-out BridgeState values owned by this thread (runtime hook or StateGuard).
    static OWNED_STATE_DEPTH: Cell<usize> = const { Cell::new(0) };
}

pub(crate) fn owned_state_depth() -> usize {
    OWNED_STATE_DEPTH.with(Cell::get)
}

fn enter_owned_state() {
    OWNED_STATE_DEPTH.with(|depth| depth.set(depth.get() + 1));
}

fn exit_owned_state() {
    OWNED_STATE_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
}

struct RuntimeCell {
    state: Option<BridgeState>,
    deferred: VecDeque<DeferredAction>,
}

pub(crate) struct BridgeRuntime {
    cell: Mutex<RuntimeCell>,
    ready: Condvar,
    reentrant_drops: AtomicUsize,
    world_saved_signal: Arc<AtomicBool>,
}

impl BridgeRuntime {
    fn new(state: BridgeState) -> Self {
        let world_saved_signal = state.aux.snapshot.saved_signal_handle();
        Self {
            cell: Mutex::new(RuntimeCell {
                state: Some(state),
                deferred: VecDeque::new(),
            }),
            ready: Condvar::new(),
            reentrant_drops: AtomicUsize::new(0),
            world_saved_signal,
        }
    }

    pub(crate) fn signal_world_saved(&self) {
        self.world_saved_signal.store(true, Ordering::SeqCst);
    }

    fn lock(&self) -> MutexGuard<'_, RuntimeCell> {
        self.cell.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn state(&self) -> StateGuard<'_> {
        StateGuard::new(self)
    }

    fn take_state(&self) -> Option<BridgeState> {
        let mut cell = self.lock();
        loop {
            if let Some(state) = cell.state.take() {
                enter_owned_state();
                return Some(state);
            }
            if owned_state_depth() > 0 {
                // Same-thread reentry while a hook or state guard owns the state.
                return None;
            }
            cell = self
                .ready
                .wait(cell)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn restore_state(&self, state: BridgeState) {
        {
            let mut cell = self.lock();
            cell.state = Some(state);
        }
        exit_owned_state();
        self.ready.notify_all();
    }

    fn record_reentrant_drop(&self, dropped: usize, reason: &str) {
        let total = self.reentrant_drops.fetch_add(dropped, Ordering::SeqCst) + dropped;
        log_bridge(
            2,
            format_args!(
                "bridge dropped {dropped} reentrant hook(s): {reason}; total dropped: {total}"
            ),
        );
    }

    fn push_deferred(&self, action: DeferredAction) {
        {
            let mut cell = self.lock();
            if cell.deferred.len() < MAX_DISPATCH_DEPTH {
                cell.deferred.push_back(action);
                return;
            }
        }
        self.record_reentrant_drop(1, "deferred queue reached MAX_DISPATCH_DEPTH");
    }

    fn take_deferred(&self) -> Option<DeferredAction> {
        self.lock().deferred.pop_front()
    }

    fn drain_deferred(
        &self,
        host: &mut BridgeHost<'_>,
        state: &mut BridgeState,
        runtime: Weak<BridgeRuntime>,
    ) {
        for _ in 0..MAX_DISPATCH_DEPTH {
            let Some(action) = self.take_deferred() else {
                return;
            };
            let mut ctx = ActiveBridgeContext::with_host(host.reborrow(), &mut *state)
                .with_runtime(runtime.clone());
            if let Err(error) = ctx.run_scoped("bridge", |ctx| action(ctx)) {
                log_bridge(1, format_args!("{error}"));
            }
        }
        let leftover = {
            let mut cell = self.lock();
            std::mem::take(&mut cell.deferred)
        };
        if !leftover.is_empty() {
            let dropped = leftover.len();
            drop(leftover);
            self.record_reentrant_drop(dropped, "deferred drain exceeded MAX_DISPATCH_DEPTH");
        }
    }
}

/// The bridge mod root: owns the persistent SDK state behind a reentrancy-safe runtime.
#[derive(Clone)]
pub struct BridgeMod {
    runtime: Arc<BridgeRuntime>,
}

impl Default for BridgeMod {
    fn default() -> Self {
        Self {
            runtime: Arc::new(BridgeRuntime::new(BridgeState::default())),
        }
    }
}

impl BridgeMod {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_data_dir(data_dir: impl Into<PathBuf>) -> Self {
        let mut state = BridgeState::default();
        state.aux = state.aux.with_data_dir(data_dir);
        Self {
            runtime: Arc::new(BridgeRuntime::new(state)),
        }
    }

    /// Exclusive staged access to the bridge state; nested same-thread access gets a temporary
    /// state instead of deadlocking, while other threads wait for the current owner.
    pub fn state(&self) -> StateGuard<'_> {
        self.runtime.state()
    }

    pub fn reentrant_drops(&self) -> usize {
        self.runtime.reentrant_drops.load(Ordering::SeqCst)
    }

    pub fn set_permission_delegate(&self, delegate: Arc<dyn PermissionProvider + Send + Sync>) {
        self.state().set_permission_delegate(delegate);
    }

    pub fn clear_permission_delegate(&self) {
        self.state().clear_permission_delegate();
    }

    pub(crate) fn signal_world_saved(&self) {
        self.runtime.signal_world_saved();
    }

    pub(crate) fn dispatch_hook<R>(
        &self,
        host: &mut dyn ServerHost,
        hook: &str,
        plugin: &str,
        f: impl FnOnce(&mut ActiveBridgeContext<'_>) -> R,
        defer: impl FnOnce() -> DeferredAction,
    ) -> Option<Result<R, String>> {
        self.dispatch_with_host(
            BridgeHost::Server(host),
            hook,
            plugin,
            f,
            Some(Box::new(defer)),
        )
    }

    pub(crate) fn dispatch_hook_non_deferrable<R>(
        &self,
        host: &mut dyn ServerHost,
        hook: &str,
        plugin: &str,
        f: impl FnOnce(&mut ActiveBridgeContext<'_>) -> R,
    ) -> Option<Result<R, String>> {
        self.dispatch_with_host(BridgeHost::Server(host), hook, plugin, f, None)
    }

    pub(crate) fn dispatch_shared_hook_non_deferrable<R>(
        &self,
        host: &dyn ModHost,
        hook: &str,
        plugin: &str,
        f: impl FnOnce(&mut ActiveBridgeContext<'_>) -> R,
    ) -> Option<Result<R, String>> {
        self.dispatch_with_host(BridgeHost::Shared(host), hook, plugin, f, None)
    }

    pub(crate) fn dispatch_level_hook_non_deferrable<R>(
        &self,
        level: &dyn LevelHost,
        hook: &str,
        plugin: &str,
        f: impl FnOnce(&mut ActiveBridgeContext<'_>) -> R,
    ) -> Option<Result<R, String>> {
        self.dispatch_with_host(BridgeHost::Level(level), hook, plugin, f, None)
    }

    fn dispatch_with_host<R>(
        &self,
        mut host: BridgeHost<'_>,
        hook: &str,
        plugin: &str,
        f: impl FnOnce(&mut ActiveBridgeContext<'_>) -> R,
        defer: Option<DeferFactory<'_>>,
    ) -> Option<Result<R, String>> {
        let Some(state) = self.runtime.take_state() else {
            match defer {
                Some(defer) => {
                    let action = defer();
                    self.runtime.push_deferred(action);
                }
                None => self.runtime.record_reentrant_drop(
                    1,
                    &format!("non-deferrable hook `{hook}` rejected while bridge state is owned"),
                ),
            }
            return None;
        };
        let runtime = Arc::downgrade(&self.runtime);
        let mut restore = RestoreStateGuard {
            runtime: &self.runtime,
            state: Some(state),
        };
        let result = {
            let state = restore.state.as_mut().expect("restore guard owns state");
            let mut ctx = ActiveBridgeContext::with_host(host.reborrow(), state)
                .with_runtime(runtime.clone());
            let result = ctx.run_scoped(plugin, f);
            if let Err(error) = &result {
                log_bridge(1, format_args!("{error}"));
            }
            result
        };
        if let Some(state) = restore.state.as_mut() {
            self.runtime.drain_deferred(&mut host, state, runtime);
        }
        drop(restore);
        Some(result)
    }
}

/// Restores checked-out `BridgeState` when dropped, including during an unwind.
struct RestoreStateGuard<'a> {
    runtime: &'a BridgeRuntime,
    state: Option<BridgeState>,
}

impl Drop for RestoreStateGuard<'_> {
    fn drop(&mut self) {
        if let Some(state) = self.state.take() {
            self.runtime.restore_state(state);
        }
    }
}

/// Owning guard over `BridgeState`; restores the staged state when dropped, including on unwind.
pub struct StateGuard<'a> {
    runtime: &'a BridgeRuntime,
    state: Option<BridgeState>,
    owned: bool,
}

impl<'a> StateGuard<'a> {
    fn new(runtime: &'a BridgeRuntime) -> Self {
        match runtime.take_state() {
            Some(state) => Self {
                runtime,
                state: Some(state),
                owned: true,
            },
            None => Self {
                runtime,
                state: Some(BridgeState::default()),
                owned: false,
            },
        }
    }
}

impl Deref for StateGuard<'_> {
    type Target = BridgeState;

    fn deref(&self) -> &BridgeState {
        self.state.as_ref().expect("state guard is live")
    }
}

impl DerefMut for StateGuard<'_> {
    fn deref_mut(&mut self) -> &mut BridgeState {
        self.state.as_mut().expect("state guard is live")
    }
}

impl Drop for StateGuard<'_> {
    fn drop(&mut self) {
        if let Some(state) = self.state.take()
            && self.owned
        {
            self.runtime.restore_state(state);
        }
    }
}

/// Scoped borrow of the server host for one callback, plus per-plugin panic isolation.
pub struct ActiveBridgeContext<'a> {
    pub(crate) host: BridgeHost<'a>,
    pub state: &'a mut BridgeState,
    pub(crate) runtime: Option<Weak<BridgeRuntime>>,
}

impl<'a> ActiveBridgeContext<'a> {
    pub fn new(host: &'a mut dyn ServerHost, state: &'a mut BridgeState) -> Self {
        Self {
            host: BridgeHost::Server(host),
            state,
            runtime: None,
        }
    }

    pub(crate) fn with_host(host: BridgeHost<'a>, state: &'a mut BridgeState) -> Self {
        Self {
            host,
            state,
            runtime: None,
        }
    }

    pub(crate) fn with_runtime(mut self, runtime: Weak<BridgeRuntime>) -> Self {
        self.runtime = Some(runtime);
        self
    }

    pub fn host(&mut self) -> &mut dyn ServerHost {
        match &mut self.host {
            BridgeHost::Server(host) => &mut **host,
            _ => panic!("server host is unavailable in this hook context"),
        }
    }

    pub(crate) fn server_host(&mut self) -> Option<&mut dyn ServerHost> {
        match &mut self.host {
            BridgeHost::Server(host) => Some(&mut **host),
            _ => None,
        }
    }

    pub(crate) fn server_host_ref(&self) -> Option<&dyn ServerHost> {
        match &self.host {
            BridgeHost::Server(host) => Some(&**host),
            _ => None,
        }
    }

    pub(crate) fn shared_host(&self) -> Option<&dyn ModHost> {
        match &self.host {
            BridgeHost::Server(host) => Some(&**host),
            BridgeHost::Shared(host) => Some(*host),
            BridgeHost::Level(_) => None,
        }
    }

    pub fn run_scoped<R>(
        &mut self,
        plugin: &str,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Result<R, String> {
        self.state.aux.faults.begin_call(plugin);
        let started = Instant::now();
        let outcome = catch_unwind(AssertUnwindSafe(|| f(self)));
        let elapsed = started.elapsed();
        self.state.aux.faults.charge_tick_budget(plugin, elapsed);
        let _ = self.state.aux.faults.end_call(plugin);
        self.state.harvest_event_faults();
        outcome.map_err(|payload| {
            let message = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("unknown panic");
            let detail = format!("plugin {plugin} panicked: {message}");
            self.state.aux.faults.record_fault(
                plugin,
                sunrise_plugin_sdk::ops::FaultKind::Panic,
                &detail,
            );
            detail
        })
    }
}

/// Restores the SDK plugin manager into bridge state even if a hook panics.
pub(crate) struct PluginManagerGuard<'a, 'b> {
    pub(crate) ctx: &'a mut ActiveBridgeContext<'b>,
    pub(crate) plugins: Option<PluginManager>,
}

impl<'a, 'b> PluginManagerGuard<'a, 'b> {
    pub(crate) fn take(ctx: &'a mut ActiveBridgeContext<'b>) -> Self {
        let plugins = std::mem::replace(&mut ctx.state.plugins, PluginManager::new());
        Self {
            ctx,
            plugins: Some(plugins),
        }
    }
}

impl Drop for PluginManagerGuard<'_, '_> {
    fn drop(&mut self) {
        if let Some(plugins) = self.plugins.take() {
            self.ctx.state.plugins = plugins;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct TestHost;

    impl mod_api::Host for TestHost {}

    impl mod_api::ServerHost for TestHost {}

    mod_api::impl_host_areas!(TestHost);
    mod_api::impl_server_host_areas!(TestHost);

    #[test]
    fn nested_hook_callback_is_deferred_without_deadlock() {
        let bridge = BridgeMod::new();
        let handle = bridge.clone();
        let nested_runs = Arc::new(AtomicUsize::new(0));
        let nested_runs_inner = Arc::clone(&nested_runs);
        let mut host = TestHost;
        let mut nested_host = TestHost;

        let outer = bridge.dispatch_hook(
            &mut host,
            "outer",
            "outer",
            move |ctx| {
                ctx.state.booted = true;
                let inner = handle.dispatch_hook(
                    &mut nested_host,
                    "inner",
                    "inner",
                    |_ctx| unreachable!("reentrant callback must be deferred"),
                    move || {
                        Box::new(move |ctx| {
                            assert!(ctx.state.booted);
                            ctx.state.booted = false;
                            nested_runs_inner.fetch_add(1, Ordering::SeqCst);
                        })
                    },
                );
                assert!(inner.is_none());
            },
            || Box::new(|_ctx| {}),
        );

        assert!(outer.is_some());
        assert_eq!(nested_runs.load(Ordering::SeqCst), 1);
        assert!(!bridge.state().booted);
    }

    #[test]
    fn panicking_hook_is_contained_and_state_is_restored() {
        let bridge = BridgeMod::new();
        bridge.state().booted = true;
        let mut host = TestHost;

        let outcome = bridge.dispatch_hook(
            &mut host,
            "exploding",
            "exploding",
            |_ctx| -> () { panic!("boom") },
            || Box::new(|_ctx| {}),
        );

        let error = outcome
            .expect("hook should run")
            .expect_err("panic must be contained");
        assert!(error.contains("plugin exploding panicked: boom"));
        assert!(bridge.state().booted);
    }

    #[test]
    fn panicking_dispatch_records_fault_and_quarantines_plugin() {
        let bridge = BridgeMod::new();
        let mut host = TestHost;
        for _ in 0..5 {
            let outcome = bridge.dispatch_hook(
                &mut host,
                "exploding",
                "demo",
                |_ctx| -> () { panic!("boom") },
                || Box::new(|_ctx| {}),
            );
            assert!(outcome.expect("hook runs").is_err());
        }
        let state = bridge.state();
        assert_eq!(
            state.fault_governor().plugin_health("demo"),
            sunrise_plugin_sdk::ops::PluginHealth::Quarantined
        );
        assert_eq!(state.fault_governor().deferred_unload_count(), 1);
    }

    #[test]
    fn dispatch_charges_tick_budget_and_records_overrun() {
        let bridge = BridgeMod::new();
        bridge.state().fault_governor_mut().set_default_tick_budget(
            sunrise_plugin_sdk::scheduler::TickBudget::new(
                std::time::Duration::ZERO,
                std::time::Duration::ZERO,
            ),
        );
        let mut host = TestHost;
        let outcome = bridge.dispatch_hook(
            &mut host,
            "work",
            "demo",
            |_ctx| 1usize,
            || Box::new(|_ctx| {}),
        );
        assert_eq!(outcome.expect("hook runs").expect("no panic"), 1);
        let state = bridge.state();
        assert!(
            state
                .fault_governor()
                .fault_history("demo", 8)
                .contains(&sunrise_plugin_sdk::ops::FaultKind::TickOverrun)
        );
    }

    #[test]
    fn reentrant_non_deferrable_hook_is_rejected_and_counted() {
        let bridge = BridgeMod::new();
        let inner_bridge = bridge.clone();
        let mut host = TestHost;
        let mut nested_host = TestHost;

        let outer = bridge.dispatch_hook(
            &mut host,
            "outer",
            "outer",
            move |_ctx| {
                let inner = inner_bridge.dispatch_hook_non_deferrable(
                    &mut nested_host,
                    "player_move",
                    "bridge",
                    |_ctx| unreachable!("reentrant non-deferrable hook must be rejected"),
                );
                assert!(inner.is_none());
            },
            || Box::new(|_ctx| {}),
        );

        assert!(outer.is_some());
        assert_eq!(bridge.reentrant_drops(), 1);
    }
}
