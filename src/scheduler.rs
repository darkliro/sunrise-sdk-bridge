//! Scheduler seams: base test scheduler ticking and the Folia bridge scheduler.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;
use std::time::Duration;

use sunrise_plugin_sdk::entity::EntityId;
use sunrise_plugin_sdk::error::{ScheduleError, SdkError, SdkResult};
use sunrise_plugin_sdk::folia::{
    AsyncOnceTask, AsyncRepeatingTask, AsyncScheduler, EntityScheduler, FoliaOwner,
    FoliaSchedulerHandle, FoliaTaskHandle, FoliaTaskId, GlobalRegionScheduler, MAX_PENDING_TASKS,
    OnceTask, RegionScheduler, RepeatingTask,
};
use sunrise_plugin_sdk::identity::WorldId;
use sunrise_plugin_sdk::plugin::owner_generation_ceiling;
use sunrise_plugin_sdk::scheduler::{Scheduler, TestScheduler};
use sunrise_plugin_sdk::server::ServerContext;
use sunrise_plugin_sdk::spatial::ChunkPos;

use crate::runtime::ActiveBridgeContext;

/// Logical tick phase tracked by the bridge scheduler.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum TickPhase {
    #[default]
    Idle,
    TickStart,
    TickEnd,
}

struct ScheduledTask {
    owner: FoliaOwner,
    target: TaskTarget,
    next_run_tick: u64,
    period: Option<u64>,
    callback: TaskCallback,
}

enum TaskTarget {
    Global,
    Region {
        _world: WorldId,
        _chunk: ChunkPos,
    },
    Entity {
        entity: EntityId,
        retired: Option<OnceTask>,
    },
}

enum TaskCallback {
    Once(OnceTask),
    Repeating(RepeatingTask),
}

struct AsyncTask {
    owner: FoliaOwner,
    next_run_tick: u64,
    period_ticks: Option<u64>,
    callback: AsyncCallback,
}

enum AsyncCallback {
    Once(AsyncOnceTask),
    Repeating(AsyncRepeatingTask),
}

struct PendingRetiredTask {
    owner: FoliaOwner,
    task: OnceTask,
}

const MAX_ASYNC_CALLBACKS_PER_TICK: usize = 32;
const MILLIS_PER_TICK: u128 = 50;

/// Bridge implementation of the four Folia scheduler traits over a logical tick clock.
pub struct BridgeFoliaScheduler {
    next_id: u64,
    current_tick: u64,
    phase: TickPhase,
    handle: OnceLock<FoliaSchedulerHandle>,
    tasks: BTreeMap<FoliaTaskId, ScheduledTask>,
    async_tasks: BTreeMap<FoliaTaskId, AsyncTask>,
    pending_retired: Vec<PendingRetiredTask>,
    retired_entities: BTreeSet<EntityId>,
    revoked_before: BTreeMap<String, u64>,
}

pub type BridgeScheduler = BridgeFoliaScheduler;

impl Default for BridgeFoliaScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeFoliaScheduler {
    pub const fn new() -> Self {
        Self {
            next_id: 1,
            current_tick: 0,
            phase: TickPhase::Idle,
            handle: OnceLock::new(),
            tasks: BTreeMap::new(),
            async_tasks: BTreeMap::new(),
            pending_retired: Vec::new(),
            retired_entities: BTreeSet::new(),
            revoked_before: BTreeMap::new(),
        }
    }

    pub const fn current_tick(&self) -> u64 {
        self.current_tick
    }

    pub const fn tick_phase(&self) -> TickPhase {
        self.phase
    }

    pub fn set_tick_phase(&mut self, phase: TickPhase) {
        self.phase = phase;
    }

    pub fn begin_tick(&mut self) {
        self.phase = TickPhase::TickStart;
    }

    pub fn end_tick(&mut self) {
        self.phase = TickPhase::TickEnd;
    }

    pub fn active_count(&self) -> usize {
        self.tasks.len() + self.async_tasks.len() + self.pending_retired.len()
    }

    /// Handle async callbacks use to submit work back to this scheduler.
    pub fn folia_handle(&self) -> FoliaSchedulerHandle {
        self.handle.get_or_init(FoliaSchedulerHandle::new).clone()
    }

    /// Host-only teardown: revokes every owner generation for `plugin_id` and drops all its work.
    pub fn cancel_plugin(&mut self, plugin_id: &str) -> usize {
        self.revoked_before
            .insert(plugin_id.to_owned(), owner_generation_ceiling());
        let task_ids: Vec<FoliaTaskId> = self
            .tasks
            .iter()
            .filter_map(|(&id, task)| (task.owner.plugin_name() == plugin_id).then_some(id))
            .collect();
        let async_ids: Vec<FoliaTaskId> = self
            .async_tasks
            .iter()
            .filter_map(|(&id, task)| (task.owner.plugin_name() == plugin_id).then_some(id))
            .collect();
        let mut removed = 0;
        for id in task_ids {
            if self.tasks.remove(&id).is_some() {
                removed += 1;
            }
        }
        for id in async_ids {
            if self.async_tasks.remove(&id).is_some() {
                removed += 1;
            }
        }
        let before = self.pending_retired.len();
        self.pending_retired
            .retain(|entry| entry.owner.plugin_name() != plugin_id);
        removed += before - self.pending_retired.len();
        removed
    }

    /// Marks an entity retired and moves its scheduled tasks' retired callbacks to the queue.
    pub fn retire_entity(&mut self, entity: EntityId) -> usize {
        self.retired_entities.insert(entity);
        let entity_ids: Vec<FoliaTaskId> = self
            .tasks
            .iter()
            .filter_map(|(&id, task)| match &task.target {
                TaskTarget::Entity { entity: e, .. } if *e == entity => Some(id),
                _ => None,
            })
            .collect();
        let count = entity_ids.len();
        for id in entity_ids {
            let Some(task) = self.tasks.remove(&id) else {
                continue;
            };
            let ScheduledTask { owner, target, .. } = task;
            if let TaskTarget::Entity {
                retired: Some(cb), ..
            } = target
            {
                self.pending_retired
                    .push(PendingRetiredTask { owner, task: cb });
            }
        }
        count
    }

    pub fn retire_entity_with(&mut self, entity: EntityId, ctx: &mut dyn ServerContext) -> usize {
        let count = self.retire_entity(entity);
        let retired = std::mem::take(&mut self.pending_retired);
        for entry in retired {
            if !self.generation_valid(&entry.owner) {
                continue;
            }
            let _ = catch_unwind(AssertUnwindSafe(|| (entry.task)(ctx)));
        }
        count
    }

    /// Advances to `current_tick` (never backwards) and runs due work deterministically.
    pub fn tick(&mut self, current_tick: u64, ctx: &mut dyn ServerContext) -> usize {
        self.current_tick = self.current_tick.max(current_tick);
        let now = self.current_tick;
        self.phase = TickPhase::TickStart;
        let mut ran = 0;

        let retired = std::mem::take(&mut self.pending_retired);
        for entry in retired {
            if !self.generation_valid(&entry.owner) {
                continue;
            }
            let _ = catch_unwind(AssertUnwindSafe(|| (entry.task)(ctx)));
            ran += 1;
        }

        let due_ids: Vec<FoliaTaskId> = self
            .tasks
            .iter()
            .filter_map(|(&id, task)| (task.next_run_tick <= now).then_some(id))
            .collect();
        for id in due_ids {
            let Some(task) = self.tasks.remove(&id) else {
                continue;
            };
            if !self.generation_valid(&task.owner) {
                continue;
            }
            let ScheduledTask {
                owner,
                target,
                period,
                callback,
                ..
            } = task;
            if self.target_is_retired(&target) {
                if let TaskTarget::Entity {
                    retired: Some(cb), ..
                } = target
                {
                    self.pending_retired
                        .push(PendingRetiredTask { owner, task: cb });
                }
                continue;
            }
            match callback {
                TaskCallback::Once(cb) => {
                    let _ = catch_unwind(AssertUnwindSafe(|| cb(ctx)));
                    ran += 1;
                }
                TaskCallback::Repeating(mut cb) => {
                    let mut handle = FoliaTaskHandle::new(id);
                    let panicked = catch_unwind(AssertUnwindSafe(|| cb(ctx, &mut handle))).is_err();
                    ran += 1;
                    if panicked || handle.is_cancelled() || !self.generation_valid(&owner) {
                        continue;
                    }
                    if self.target_is_retired(&target) {
                        if let TaskTarget::Entity {
                            retired: Some(cb), ..
                        } = target
                        {
                            self.pending_retired
                                .push(PendingRetiredTask { owner, task: cb });
                        }
                        continue;
                    }
                    if let Some(period) = period {
                        self.tasks.insert(
                            id,
                            ScheduledTask {
                                owner,
                                target,
                                next_run_tick: now.saturating_add(period),
                                period: Some(period),
                                callback: TaskCallback::Repeating(cb),
                            },
                        );
                    }
                }
            }
        }

        ran += self.run_async_due(now);
        self.phase = TickPhase::TickEnd;
        ran
    }

    pub fn tick_with(&mut self, ctx: &mut dyn ServerContext) -> usize {
        let next = self.current_tick.saturating_add(1);
        self.tick(next, ctx)
    }

    pub fn advance_with(&mut self, ticks: u64, ctx: &mut dyn ServerContext) -> usize {
        let mut ran = 0;
        for _ in 0..ticks {
            ran += self.tick_with(ctx);
        }
        ran
    }

    /// Runs due async work on the calling thread, bounded per tick.
    pub fn tick_async(&mut self, current_tick: u64) -> usize {
        self.current_tick = self.current_tick.max(current_tick);
        let now = self.current_tick;
        self.phase = TickPhase::TickStart;
        let ran = self.run_async_due(now);
        self.phase = TickPhase::TickEnd;
        ran
    }

    fn run_async_due(&mut self, now: u64) -> usize {
        let due_ids: Vec<FoliaTaskId> = self
            .async_tasks
            .iter()
            .filter_map(|(&id, task)| (task.next_run_tick <= now).then_some(id))
            .take(MAX_ASYNC_CALLBACKS_PER_TICK)
            .collect();
        if due_ids.is_empty() {
            return 0;
        }
        let handle = self.folia_handle();
        let mut ran = 0;
        for id in due_ids {
            let Some(task) = self.async_tasks.remove(&id) else {
                continue;
            };
            if !self.generation_valid(&task.owner) {
                continue;
            }
            let AsyncTask {
                owner,
                period_ticks,
                callback,
                ..
            } = task;
            match callback {
                AsyncCallback::Once(cb) => {
                    let _ = catch_unwind(AssertUnwindSafe(|| cb(&handle)));
                    ran += 1;
                }
                AsyncCallback::Repeating(mut cb) => {
                    let mut task_handle = FoliaTaskHandle::new(id);
                    let panicked =
                        catch_unwind(AssertUnwindSafe(|| cb(&mut task_handle, &handle))).is_err();
                    ran += 1;
                    if panicked || task_handle.is_cancelled() || !self.generation_valid(&owner) {
                        continue;
                    }
                    if let Some(period) = period_ticks {
                        self.async_tasks.insert(
                            id,
                            AsyncTask {
                                owner,
                                next_run_tick: now.saturating_add(period),
                                period_ticks: Some(period),
                                callback: AsyncCallback::Repeating(cb),
                            },
                        );
                    }
                }
            }
        }
        ran
    }

    fn alloc_id(&mut self) -> FoliaTaskId {
        let id = FoliaTaskId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn generation_valid(&self, owner: &FoliaOwner) -> bool {
        self.revoked_before
            .get(owner.plugin_name())
            .is_none_or(|cutoff| owner.generation() > *cutoff)
    }

    fn ensure_owner(&self, owner: &FoliaOwner) -> SdkResult<()> {
        if self.generation_valid(owner) {
            Ok(())
        } else {
            Err(SdkError::Schedule(ScheduleError::OwnerRevoked))
        }
    }

    fn pending_count(&self, plugin: &str) -> usize {
        let tick = self
            .tasks
            .values()
            .filter(|task| task.owner.plugin_name() == plugin)
            .count();
        let async_tasks = self
            .async_tasks
            .values()
            .filter(|task| task.owner.plugin_name() == plugin)
            .count();
        let retired = self
            .pending_retired
            .iter()
            .filter(|entry| entry.owner.plugin_name() == plugin)
            .count();
        tick + async_tasks + retired
    }

    fn ensure_capacity(&self, plugin: &str) -> SdkResult<()> {
        let pending = self.pending_count(plugin);
        if pending >= MAX_PENDING_TASKS {
            return Err(SdkError::Schedule(ScheduleError::QueueFull {
                pending,
                cap: MAX_PENDING_TASKS,
            }));
        }
        Ok(())
    }

    fn target_is_retired(&self, target: &TaskTarget) -> bool {
        match target {
            TaskTarget::Entity { entity, .. } => self.retired_entities.contains(entity),
            TaskTarget::Global | TaskTarget::Region { .. } => false,
        }
    }

    fn schedule_tick_task(
        &mut self,
        owner: &FoliaOwner,
        target: TaskTarget,
        delay: u64,
        period: Option<u64>,
        callback: TaskCallback,
    ) -> SdkResult<FoliaTaskId> {
        self.ensure_capacity(owner.plugin_name())?;
        let id = self.alloc_id();
        match target {
            TaskTarget::Entity { entity, retired } if self.retired_entities.contains(&entity) => {
                if let Some(cb) = retired {
                    self.pending_retired.push(PendingRetiredTask {
                        owner: owner.clone(),
                        task: cb,
                    });
                }
            }
            target => {
                self.tasks.insert(
                    id,
                    ScheduledTask {
                        owner: owner.clone(),
                        target,
                        next_run_tick: self.current_tick.saturating_add(delay),
                        period,
                        callback,
                    },
                );
            }
        }
        Ok(id)
    }

    fn schedule_async_task(
        &mut self,
        owner: &FoliaOwner,
        delay: Duration,
        period: Option<Duration>,
        callback: AsyncCallback,
    ) -> SdkResult<FoliaTaskId> {
        self.ensure_capacity(owner.plugin_name())?;
        let id = self.alloc_id();
        let delay_ticks = duration_to_ticks(delay);
        let period_ticks = period.map(|period| duration_to_ticks(period).max(1));
        self.async_tasks.insert(
            id,
            AsyncTask {
                owner: owner.clone(),
                next_run_tick: self.current_tick.saturating_add(delay_ticks),
                period_ticks,
                callback,
            },
        );
        Ok(id)
    }

    fn cancel_owned(&mut self, owner: &FoliaOwner, id: FoliaTaskId) -> SdkResult<()> {
        self.ensure_owner(owner)?;
        let plugin = owner.plugin_name();
        if let Some(task) = self.tasks.get(&id) {
            if task.owner.plugin_name() != plugin {
                return Err(SdkError::TaskNotFound(id.0));
            }
            self.tasks.remove(&id);
            return Ok(());
        }
        if let Some(task) = self.async_tasks.get(&id) {
            if task.owner.plugin_name() != plugin {
                return Err(SdkError::TaskNotFound(id.0));
            }
            self.async_tasks.remove(&id);
            return Ok(());
        }
        Err(SdkError::TaskNotFound(id.0))
    }
}

fn validate_tick_delay(delay: u64) -> SdkResult<()> {
    if delay == 0 {
        return Err(SdkError::InvalidArgument(
            "folia tick delay must be >= 1".to_owned(),
        ));
    }
    Ok(())
}

fn validate_tick_period(period: u64) -> SdkResult<()> {
    if period == 0 {
        return Err(SdkError::InvalidArgument(
            "folia tick period must be >= 1".to_owned(),
        ));
    }
    Ok(())
}

fn validate_async_period(period: Duration) -> SdkResult<()> {
    if period.is_zero() {
        return Err(SdkError::InvalidArgument(
            "folia async period must be > 0".to_owned(),
        ));
    }
    Ok(())
}

fn duration_to_ticks(duration: Duration) -> u64 {
    let millis = duration.as_millis();
    if millis == 0 {
        return 0;
    }
    let ticks = millis.div_ceil(MILLIS_PER_TICK);
    u64::try_from(ticks).unwrap_or(u64::MAX)
}

impl GlobalRegionScheduler for BridgeFoliaScheduler {
    fn run(&mut self, owner: &FoliaOwner, task: OnceTask) -> SdkResult<FoliaTaskId> {
        self.ensure_owner(owner)?;
        self.schedule_tick_task(owner, TaskTarget::Global, 1, None, TaskCallback::Once(task))
    }

    fn run_delayed(
        &mut self,
        owner: &FoliaOwner,
        delay: u64,
        task: OnceTask,
    ) -> SdkResult<FoliaTaskId> {
        validate_tick_delay(delay)?;
        self.ensure_owner(owner)?;
        self.schedule_tick_task(
            owner,
            TaskTarget::Global,
            delay,
            None,
            TaskCallback::Once(task),
        )
    }

    fn run_at_fixed_rate(
        &mut self,
        owner: &FoliaOwner,
        delay: u64,
        period: u64,
        task: RepeatingTask,
    ) -> SdkResult<FoliaTaskId> {
        validate_tick_delay(delay)?;
        validate_tick_period(period)?;
        self.ensure_owner(owner)?;
        self.schedule_tick_task(
            owner,
            TaskTarget::Global,
            delay,
            Some(period),
            TaskCallback::Repeating(task),
        )
    }

    fn cancel(&mut self, owner: &FoliaOwner, id: FoliaTaskId) -> SdkResult<()> {
        self.cancel_owned(owner, id)
    }
}

impl RegionScheduler for BridgeFoliaScheduler {
    fn run(
        &mut self,
        owner: &FoliaOwner,
        world: WorldId,
        chunk: ChunkPos,
        task: OnceTask,
    ) -> SdkResult<FoliaTaskId> {
        self.ensure_owner(owner)?;
        self.schedule_tick_task(
            owner,
            TaskTarget::Region {
                _world: world,
                _chunk: chunk,
            },
            1,
            None,
            TaskCallback::Once(task),
        )
    }

    fn run_delayed(
        &mut self,
        owner: &FoliaOwner,
        world: WorldId,
        chunk: ChunkPos,
        delay: u64,
        task: OnceTask,
    ) -> SdkResult<FoliaTaskId> {
        validate_tick_delay(delay)?;
        self.ensure_owner(owner)?;
        self.schedule_tick_task(
            owner,
            TaskTarget::Region {
                _world: world,
                _chunk: chunk,
            },
            delay,
            None,
            TaskCallback::Once(task),
        )
    }

    fn run_at_fixed_rate(
        &mut self,
        owner: &FoliaOwner,
        world: WorldId,
        chunk: ChunkPos,
        delay: u64,
        period: u64,
        task: RepeatingTask,
    ) -> SdkResult<FoliaTaskId> {
        validate_tick_delay(delay)?;
        validate_tick_period(period)?;
        self.ensure_owner(owner)?;
        self.schedule_tick_task(
            owner,
            TaskTarget::Region {
                _world: world,
                _chunk: chunk,
            },
            delay,
            Some(period),
            TaskCallback::Repeating(task),
        )
    }

    fn cancel(&mut self, owner: &FoliaOwner, id: FoliaTaskId) -> SdkResult<()> {
        self.cancel_owned(owner, id)
    }
}

impl EntityScheduler for BridgeFoliaScheduler {
    fn run(
        &mut self,
        owner: &FoliaOwner,
        entity: EntityId,
        task: OnceTask,
        retired: Option<OnceTask>,
    ) -> SdkResult<FoliaTaskId> {
        self.ensure_owner(owner)?;
        self.schedule_tick_task(
            owner,
            TaskTarget::Entity { entity, retired },
            1,
            None,
            TaskCallback::Once(task),
        )
    }

    fn run_delayed(
        &mut self,
        owner: &FoliaOwner,
        entity: EntityId,
        delay: u64,
        task: OnceTask,
        retired: Option<OnceTask>,
    ) -> SdkResult<FoliaTaskId> {
        validate_tick_delay(delay)?;
        self.ensure_owner(owner)?;
        self.schedule_tick_task(
            owner,
            TaskTarget::Entity { entity, retired },
            delay,
            None,
            TaskCallback::Once(task),
        )
    }

    fn run_at_fixed_rate(
        &mut self,
        owner: &FoliaOwner,
        entity: EntityId,
        delay: u64,
        period: u64,
        task: RepeatingTask,
        retired: Option<OnceTask>,
    ) -> SdkResult<FoliaTaskId> {
        validate_tick_delay(delay)?;
        validate_tick_period(period)?;
        self.ensure_owner(owner)?;
        self.schedule_tick_task(
            owner,
            TaskTarget::Entity { entity, retired },
            delay,
            Some(period),
            TaskCallback::Repeating(task),
        )
    }

    fn cancel(&mut self, owner: &FoliaOwner, id: FoliaTaskId) -> SdkResult<()> {
        self.cancel_owned(owner, id)
    }
}

impl AsyncScheduler for BridgeFoliaScheduler {
    fn run_now(&mut self, owner: &FoliaOwner, task: AsyncOnceTask) -> SdkResult<FoliaTaskId> {
        self.ensure_owner(owner)?;
        self.schedule_async_task(owner, Duration::ZERO, None, AsyncCallback::Once(task))
    }

    fn run_delayed(
        &mut self,
        owner: &FoliaOwner,
        delay: Duration,
        task: AsyncOnceTask,
    ) -> SdkResult<FoliaTaskId> {
        self.ensure_owner(owner)?;
        self.schedule_async_task(owner, delay, None, AsyncCallback::Once(task))
    }

    fn run_at_fixed_rate(
        &mut self,
        owner: &FoliaOwner,
        delay: Duration,
        period: Duration,
        task: AsyncRepeatingTask,
    ) -> SdkResult<FoliaTaskId> {
        validate_async_period(period)?;
        self.ensure_owner(owner)?;
        self.schedule_async_task(owner, delay, Some(period), AsyncCallback::Repeating(task))
    }

    fn cancel(&mut self, owner: &FoliaOwner, id: FoliaTaskId) -> SdkResult<()> {
        self.cancel_owned(owner, id)
    }
}

pub fn tick_base_scheduler(ctx: &mut ActiveBridgeContext<'_>) -> usize {
    tick_scheduler(&mut ctx.state.scheduler)
}

pub(crate) fn tick_scheduler(scheduler: &mut TestScheduler) -> usize {
    scheduler.tick();
    Scheduler::current_tick(scheduler) as usize
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use sunrise_plugin_sdk::live_host::LiveServerHost;

    use super::*;

    fn owner_for(host: &mut LiveServerHost, name: &str) -> FoliaOwner {
        host.plugin_context(name).folia_owner()
    }

    #[test]
    fn scheduler_drive_advances_base_scheduler() {
        let mut scheduler = TestScheduler::new();
        assert_eq!(tick_scheduler(&mut scheduler), 1);
        assert_eq!(Scheduler::current_tick(&scheduler), 1);
    }

    #[test]
    fn delayed_task_runs_on_due_tick() {
        let mut scheduler = BridgeFoliaScheduler::new();
        let mut host = LiveServerHost::new();
        let owner = owner_for(&mut host, "alpha");
        let hits = Arc::new(AtomicU32::new(0));
        let h = Arc::clone(&hits);

        GlobalRegionScheduler::run_delayed(
            &mut scheduler,
            &owner,
            2,
            Box::new(move |_| {
                h.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .expect("schedule delayed task");

        assert_eq!(scheduler.tick(1, &mut host), 0);
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert_eq!(scheduler.tick(2, &mut host), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(scheduler.tick(3, &mut host), 0);
        assert_eq!(scheduler.tick_phase(), TickPhase::TickEnd);
        scheduler.set_tick_phase(TickPhase::Idle);
        assert_eq!(scheduler.tick_phase(), TickPhase::Idle);
    }

    #[test]
    fn fixed_rate_task_reschedules_until_self_cancelled() {
        let mut scheduler = BridgeFoliaScheduler::new();
        let mut host = LiveServerHost::new();
        let owner = owner_for(&mut host, "alpha");
        let hits = Arc::new(AtomicU32::new(0));
        let h = Arc::clone(&hits);

        let id = GlobalRegionScheduler::run_at_fixed_rate(
            &mut scheduler,
            &owner,
            1,
            2,
            Box::new(move |_, handle| {
                let count = h.fetch_add(1, Ordering::SeqCst) + 1;
                if count == 3 {
                    handle.cancel();
                }
            }),
        )
        .expect("schedule fixed rate task");
        assert!(id.as_u64() >= 1);

        assert_eq!(scheduler.tick(1, &mut host), 1);
        assert_eq!(scheduler.tick(2, &mut host), 0);
        assert_eq!(scheduler.tick(3, &mut host), 1);
        assert_eq!(scheduler.tick(4, &mut host), 0);
        assert_eq!(scheduler.tick(5, &mut host), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_eq!(scheduler.active_count(), 0);
        assert_eq!(scheduler.tick(6, &mut host), 0);
    }

    #[test]
    fn cancel_plugin_removes_tasks_across_all_schedulers() {
        let mut scheduler = BridgeFoliaScheduler::new();
        let mut host = LiveServerHost::new();
        let alpha = owner_for(&mut host, "alpha");
        let beta = owner_for(&mut host, "beta");
        let world = WorldId::new("overworld").expect("world id");
        let chunk = ChunkPos::new(0, 0);
        let entity = EntityId::new(7);
        let alpha_hits = Arc::new(AtomicU32::new(0));
        let beta_hits = Arc::new(AtomicU32::new(0));

        let a = Arc::clone(&alpha_hits);
        GlobalRegionScheduler::run_delayed(
            &mut scheduler,
            &alpha,
            1,
            Box::new(move |_| {
                a.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .expect("global task");
        let a = Arc::clone(&alpha_hits);
        RegionScheduler::run_delayed(
            &mut scheduler,
            &alpha,
            world,
            chunk,
            1,
            Box::new(move |_| {
                a.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .expect("region task");
        let a = Arc::clone(&alpha_hits);
        EntityScheduler::run_delayed(
            &mut scheduler,
            &alpha,
            entity,
            1,
            Box::new(move |_| {
                a.fetch_add(1, Ordering::SeqCst);
            }),
            None,
        )
        .expect("entity task");
        let a = Arc::clone(&alpha_hits);
        AsyncScheduler::run_now(
            &mut scheduler,
            &alpha,
            Box::new(move |_| {
                a.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .expect("async task");
        let b = Arc::clone(&beta_hits);
        GlobalRegionScheduler::run_delayed(
            &mut scheduler,
            &beta,
            1,
            Box::new(move |_| {
                b.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .expect("beta task");

        assert_eq!(scheduler.cancel_plugin("alpha"), 4);
        assert_eq!(scheduler.cancel_plugin("alpha"), 0);
        assert_eq!(scheduler.active_count(), 1);
        assert_eq!(scheduler.tick(1, &mut host), 1);
        assert_eq!(alpha_hits.load(Ordering::SeqCst), 0);
        assert_eq!(beta_hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cancel_plugin_revokes_owner_generation() {
        let mut scheduler = BridgeFoliaScheduler::new();
        let mut host = LiveServerHost::new();
        let old = owner_for(&mut host, "alpha");
        let old_hits = Arc::new(AtomicU32::new(0));
        let h = Arc::clone(&old_hits);

        let task = GlobalRegionScheduler::run_delayed(
            &mut scheduler,
            &old,
            1,
            Box::new(move |_| {
                h.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .expect("old task");

        assert_eq!(scheduler.cancel_plugin("alpha"), 1);
        assert_eq!(
            GlobalRegionScheduler::cancel(&mut scheduler, &old, task),
            Err(SdkError::Schedule(ScheduleError::OwnerRevoked))
        );
        assert!(matches!(
            GlobalRegionScheduler::run(&mut scheduler, &old, Box::new(|_| {})),
            Err(SdkError::Schedule(ScheduleError::OwnerRevoked))
        ));
        assert_eq!(scheduler.tick(1, &mut host), 0);
        assert_eq!(old_hits.load(Ordering::SeqCst), 0);

        let fresh = owner_for(&mut host, "alpha");
        let fresh_hits = Arc::new(AtomicU32::new(0));
        let h = Arc::clone(&fresh_hits);
        GlobalRegionScheduler::run(
            &mut scheduler,
            &fresh,
            Box::new(move |_| {
                h.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .expect("fresh task");
        assert_eq!(scheduler.tick(2, &mut host), 1);
        assert_eq!(fresh_hits.load(Ordering::SeqCst), 1);
        assert_eq!(old_hits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn entity_retirement_runs_retired_callback() {
        let mut scheduler = BridgeFoliaScheduler::new();
        let mut host = LiveServerHost::new();
        let owner = owner_for(&mut host, "alpha");
        let entity = EntityId::new(42);
        let retired_hits = Arc::new(AtomicU32::new(0));
        let r = Arc::clone(&retired_hits);

        EntityScheduler::run_delayed(
            &mut scheduler,
            &owner,
            entity,
            5,
            Box::new(|_| {}),
            Some(Box::new(move |_| {
                r.fetch_add(1, Ordering::SeqCst);
            })),
        )
        .expect("entity task");

        assert_eq!(scheduler.retire_entity(entity), 1);
        assert_eq!(scheduler.tick(1, &mut host), 1);
        assert_eq!(retired_hits.load(Ordering::SeqCst), 1);
    }
}
