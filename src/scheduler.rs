//! Scheduler seams: base test scheduler ticking and the Folia bridge scheduler.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use sunrise_plugin_sdk::entity::EntityId;
use sunrise_plugin_sdk::error::{ScheduleError, SdkError, SdkResult};
use sunrise_plugin_sdk::folia::{
    AsyncOnceTask, AsyncRepeatingTask, AsyncScheduler, EntityScheduler, FoliaOwner,
    FoliaSchedulerHandle, FoliaTaskHandle, FoliaTaskId, FoliaTaskTarget, GlobalRegionScheduler,
    MAX_PENDING_TASKS, OnceTask, PendingFoliaTask, RegionScheduler, RepeatingTask,
};
use sunrise_plugin_sdk::identity::WorldId;
use sunrise_plugin_sdk::ops::FaultKind;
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
const MAX_RETIRED_ENTITIES: usize = 10_000;
const MILLIS_PER_TICK: u128 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum TaskSource {
    Scheduled,
    Handle,
}

type InFlightKey = (TaskSource, FoliaTaskId);

#[derive(Default)]
struct InFlightTasks {
    owners: BTreeMap<InFlightKey, String>,
    cancelled: BTreeSet<InFlightKey>,
}

/// Bridge implementation of the four Folia scheduler traits over a logical tick clock.
pub struct BridgeFoliaScheduler {
    next_id: u64,
    current_tick: u64,
    phase: TickPhase,
    handle: OnceLock<FoliaSchedulerHandle>,
    tasks: BTreeMap<FoliaTaskId, ScheduledTask>,
    async_tasks: BTreeMap<FoliaTaskId, AsyncTask>,
    async_cursor: FoliaTaskId,
    pending_retired: Vec<PendingRetiredTask>,
    retired_entities: BTreeSet<EntityId>,
    retired_order: VecDeque<EntityId>,
    revoked_before: Arc<Mutex<BTreeMap<String, u64>>>,
    in_flight: Arc<Mutex<InFlightTasks>>,
}

pub type BridgeScheduler = BridgeFoliaScheduler;

impl Default for BridgeFoliaScheduler {
    fn default() -> Self {
        Self::new()
    }
}

fn lock_revoked(revoked: &Mutex<BTreeMap<String, u64>>) -> MutexGuard<'_, BTreeMap<String, u64>> {
    match revoked.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn lock_in_flight(in_flight: &Mutex<InFlightTasks>) -> MutexGuard<'_, InFlightTasks> {
    match in_flight.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn generation_valid_with(revoked: &Mutex<BTreeMap<String, u64>>, owner: &FoliaOwner) -> bool {
    lock_revoked(revoked)
        .get(owner.plugin_name())
        .is_none_or(|cutoff| owner.generation() > *cutoff)
}

fn in_flight_cancelled(
    in_flight: &Mutex<InFlightTasks>,
    source: TaskSource,
    id: FoliaTaskId,
) -> bool {
    lock_in_flight(in_flight).cancelled.contains(&(source, id))
}

pub struct DueOutcome {
    tick_reschedule: Vec<(FoliaTaskId, ScheduledTask)>,
    async_reschedule: Vec<(FoliaTaskId, AsyncTask)>,
    ran: usize,
}

pub struct DueTasks {
    handle: Option<FoliaSchedulerHandle>,
    retired: Vec<PendingRetiredTask>,
    tick_tasks: Vec<(FoliaTaskId, ScheduledTask)>,
    async_tasks: Vec<(FoliaTaskId, AsyncTask)>,
    submitted: Vec<PendingFoliaTask>,
    revoked_before: Arc<Mutex<BTreeMap<String, u64>>>,
    in_flight: Arc<Mutex<InFlightTasks>>,
}

impl DueTasks {
    pub fn run(self, ctx: &mut dyn ServerContext) -> DueOutcome {
        let DueTasks {
            handle,
            retired,
            tick_tasks,
            async_tasks,
            submitted,
            revoked_before,
            in_flight,
        } = self;
        let mut outcome = DueOutcome {
            tick_reschedule: Vec::new(),
            async_reschedule: Vec::new(),
            ran: 0,
        };

        for entry in retired {
            if !generation_valid_with(&revoked_before, &entry.owner) {
                continue;
            }
            if catch_unwind(AssertUnwindSafe(|| (entry.task)(ctx))).is_err() {
                record_scheduler_fault(ctx, entry.owner.plugin_name(), "scheduled task panicked");
            }
            outcome.ran += 1;
        }

        for (id, task) in tick_tasks {
            if in_flight_cancelled(&in_flight, TaskSource::Scheduled, id) {
                continue;
            }
            let ScheduledTask {
                owner,
                target,
                next_run_tick,
                period,
                callback,
            } = task;
            if !generation_valid_with(&revoked_before, &owner) {
                continue;
            }
            match callback {
                TaskCallback::Once(cb) => {
                    if catch_unwind(AssertUnwindSafe(|| cb(ctx))).is_err() {
                        record_scheduler_fault(ctx, owner.plugin_name(), "scheduled task panicked");
                    }
                    outcome.ran += 1;
                }
                TaskCallback::Repeating(mut cb) => {
                    let mut task_handle = FoliaTaskHandle::new(id);
                    let panicked =
                        catch_unwind(AssertUnwindSafe(|| cb(ctx, &mut task_handle))).is_err();
                    if panicked {
                        record_scheduler_fault(ctx, owner.plugin_name(), "repeating task panicked");
                    }
                    outcome.ran += 1;
                    if panicked
                        || task_handle.is_cancelled()
                        || in_flight_cancelled(&in_flight, TaskSource::Scheduled, id)
                        || !generation_valid_with(&revoked_before, &owner)
                    {
                        continue;
                    }
                    if let Some(period) = period {
                        outcome.tick_reschedule.push((
                            id,
                            ScheduledTask {
                                owner,
                                target,
                                next_run_tick: next_run_tick.saturating_add(period),
                                period: Some(period),
                                callback: TaskCallback::Repeating(cb),
                            },
                        ));
                    }
                }
            }
        }

        let (async_ran, async_reschedule) = match handle.as_ref() {
            Some(handle) if !async_tasks.is_empty() => {
                run_async_tasks(async_tasks, handle, &revoked_before, &in_flight)
            }
            _ => (0, Vec::new()),
        };
        outcome.ran += async_ran;
        outcome.async_reschedule = async_reschedule;

        for task in submitted {
            let id = task.id();
            if in_flight_cancelled(&in_flight, TaskSource::Handle, id) {
                continue;
            }
            if let (Some(plugin), Some(generation)) = (task.owner(), task.generation()) {
                let revoked = lock_revoked(&revoked_before)
                    .get(plugin)
                    .is_some_and(|cutoff| generation <= *cutoff);
                if revoked {
                    continue;
                }
            }
            let owner = task.owner().unwrap_or("unknown").to_owned();
            if catch_unwind(AssertUnwindSafe(|| task.run(ctx))).is_err() {
                record_scheduler_fault(ctx, &owner, "task panicked");
            }
            outcome.ran += 1;
        }

        outcome
    }
}

fn record_scheduler_fault(ctx: &mut dyn ServerContext, plugin: &str, detail: &str) {
    if let Some(governor) = ctx.fault_governor() {
        governor.record_fault(plugin, FaultKind::Panic, detail);
    }
}

impl BridgeFoliaScheduler {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            current_tick: 0,
            phase: TickPhase::Idle,
            handle: OnceLock::new(),
            tasks: BTreeMap::new(),
            async_tasks: BTreeMap::new(),
            async_cursor: FoliaTaskId(0),
            pending_retired: Vec::new(),
            retired_entities: BTreeSet::new(),
            retired_order: VecDeque::new(),
            revoked_before: Arc::new(Mutex::new(BTreeMap::new())),
            in_flight: Arc::new(Mutex::new(InFlightTasks::default())),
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
        lock_revoked(&self.revoked_before).insert(plugin_id.to_owned(), owner_generation_ceiling());
        let mut removed = 0;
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
        {
            let mut in_flight = lock_in_flight(&self.in_flight);
            let matching: Vec<InFlightKey> = in_flight
                .owners
                .iter()
                .filter_map(|(&key, owner)| (owner == plugin_id).then_some(key))
                .collect();
            for key in matching {
                in_flight.cancelled.insert(key);
                removed += 1;
            }
        }
        if let Some(handle) = self.handle.get() {
            removed += handle.cancel_plugin(plugin_id);
        }
        removed
    }

    fn mark_retired(&mut self, entity: EntityId) {
        if !self.retired_entities.insert(entity) {
            return;
        }
        self.retired_order.push_back(entity);
        while self.retired_order.len() > MAX_RETIRED_ENTITIES {
            if let Some(evicted) = self.retired_order.pop_front() {
                self.retired_entities.remove(&evicted);
            }
        }
    }

    /// Marks an entity retired and moves its scheduled tasks' retired callbacks to the queue.
    pub fn retire_entity(&mut self, entity: EntityId) -> usize {
        self.mark_retired(entity);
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

    /// Extracts due work so callbacks can run while this scheduler stays live in the context.
    pub fn take_due_tasks(&mut self, current_tick: u64) -> DueTasks {
        self.current_tick = self.current_tick.max(current_tick);
        let now = self.current_tick;
        self.phase = TickPhase::TickStart;

        let retired = std::mem::take(&mut self.pending_retired);

        let mut tick_tasks = Vec::new();
        if self.tasks.values().any(|task| task.next_run_tick <= now) {
            let due_ids: Vec<FoliaTaskId> = self
                .tasks
                .iter()
                .filter_map(|(&id, task)| (task.next_run_tick <= now).then_some(id))
                .collect();
            tick_tasks.reserve(due_ids.len());
            for id in due_ids {
                let Some(task) = self.tasks.remove(&id) else {
                    continue;
                };
                if !self.generation_valid(&task.owner) {
                    continue;
                }
                if self.target_is_retired(&task.target) {
                    if let TaskTarget::Entity {
                        retired: Some(cb), ..
                    } = task.target
                    {
                        self.pending_retired.push(PendingRetiredTask {
                            owner: task.owner,
                            task: cb,
                        });
                    }
                    continue;
                }
                tick_tasks.push((id, task));
            }
        }

        let async_tasks = self.take_due_async(now);

        let submitted = match self.handle.get() {
            Some(handle) => handle.drain(),
            None => Vec::new(),
        };
        let submitted: Vec<PendingFoliaTask> = submitted
            .into_iter()
            .filter(|task| {
                if let (Some(plugin), Some(generation)) = (task.owner(), task.generation()) {
                    let revoked = lock_revoked(&self.revoked_before)
                        .get(plugin)
                        .is_some_and(|cutoff| generation <= *cutoff);
                    if revoked {
                        return false;
                    }
                }
                match task.target() {
                    FoliaTaskTarget::Entity(entity) => !self.retired_entities.contains(entity),
                    _ => true,
                }
            })
            .collect();

        if !tick_tasks.is_empty() || !async_tasks.is_empty() || !submitted.is_empty() {
            let mut in_flight = lock_in_flight(&self.in_flight);
            for (id, task) in &tick_tasks {
                in_flight.owners.insert(
                    (TaskSource::Scheduled, *id),
                    task.owner.plugin_name().to_owned(),
                );
            }
            for (id, task) in &async_tasks {
                in_flight.owners.insert(
                    (TaskSource::Scheduled, *id),
                    task.owner.plugin_name().to_owned(),
                );
            }
            for task in &submitted {
                if let Some(owner) = task.owner() {
                    in_flight
                        .owners
                        .insert((TaskSource::Handle, task.id()), owner.to_owned());
                }
            }
        }

        DueTasks {
            handle: (!async_tasks.is_empty()).then(|| self.folia_handle()),
            retired,
            tick_tasks,
            async_tasks,
            submitted,
            revoked_before: Arc::clone(&self.revoked_before),
            in_flight: Arc::clone(&self.in_flight),
        }
    }

    pub fn finish_due(&mut self, outcome: DueOutcome) -> usize {
        let cancelled = {
            let in_flight = lock_in_flight(&self.in_flight);
            in_flight.cancelled.clone()
        };
        for (id, task) in outcome.tick_reschedule {
            if cancelled.contains(&(TaskSource::Scheduled, id))
                || !self.generation_valid(&task.owner)
            {
                continue;
            }
            if self.target_is_retired(&task.target) {
                if let TaskTarget::Entity {
                    retired: Some(cb), ..
                } = task.target
                {
                    self.pending_retired.push(PendingRetiredTask {
                        owner: task.owner,
                        task: cb,
                    });
                }
                continue;
            }
            self.tasks.insert(id, task);
        }
        for (id, task) in outcome.async_reschedule {
            if cancelled.contains(&(TaskSource::Scheduled, id))
                || !self.generation_valid(&task.owner)
            {
                continue;
            }
            self.async_tasks.insert(id, task);
        }
        {
            let mut in_flight = lock_in_flight(&self.in_flight);
            in_flight.owners.clear();
            in_flight.cancelled.clear();
        }
        self.phase = TickPhase::TickEnd;
        outcome.ran
    }

    fn take_due_async(&mut self, now: u64) -> Vec<(FoliaTaskId, AsyncTask)> {
        if self
            .async_tasks
            .values()
            .all(|task| task.next_run_tick > now)
        {
            return Vec::new();
        }
        let cursor = self.async_cursor.0;
        let mut ids = Vec::new();
        for (&id, task) in self
            .async_tasks
            .range(FoliaTaskId(cursor.saturating_add(1))..)
        {
            if task.next_run_tick <= now {
                ids.push(id);
                if ids.len() == MAX_ASYNC_CALLBACKS_PER_TICK {
                    break;
                }
            }
        }
        if ids.len() < MAX_ASYNC_CALLBACKS_PER_TICK {
            for (&id, task) in self.async_tasks.range(..=FoliaTaskId(cursor)) {
                if task.next_run_tick <= now {
                    ids.push(id);
                    if ids.len() == MAX_ASYNC_CALLBACKS_PER_TICK {
                        break;
                    }
                }
            }
        }
        if let Some(&last) = ids.last() {
            self.async_cursor = last;
        }
        let mut tasks = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(task) = self.async_tasks.remove(&id) {
                tasks.push((id, task));
            }
        }
        tasks
    }

    /// Advances to `current_tick` (never backwards) and runs due work deterministically.
    pub fn tick(&mut self, current_tick: u64, ctx: &mut dyn ServerContext) -> usize {
        let due = self.take_due_tasks(current_tick);
        let outcome = due.run(ctx);
        self.finish_due(outcome)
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
        let tasks = self.take_due_async(now);
        if tasks.is_empty() {
            self.phase = TickPhase::TickEnd;
            return 0;
        }
        {
            let mut in_flight = lock_in_flight(&self.in_flight);
            for (id, task) in &tasks {
                in_flight.owners.insert(
                    (TaskSource::Scheduled, *id),
                    task.owner.plugin_name().to_owned(),
                );
            }
        }
        let handle = self.folia_handle();
        let revoked_before = Arc::clone(&self.revoked_before);
        let in_flight = Arc::clone(&self.in_flight);
        let (ran, reschedule) = run_async_tasks(tasks, &handle, &revoked_before, &in_flight);
        let cancelled = {
            let in_flight = lock_in_flight(&self.in_flight);
            in_flight.cancelled.clone()
        };
        for (id, task) in reschedule {
            if cancelled.contains(&(TaskSource::Scheduled, id))
                || !self.generation_valid(&task.owner)
            {
                continue;
            }
            self.async_tasks.insert(id, task);
        }
        {
            let mut in_flight = lock_in_flight(&self.in_flight);
            in_flight.owners.clear();
            in_flight.cancelled.clear();
        }
        self.phase = TickPhase::TickEnd;
        ran
    }

    fn alloc_id(&mut self) -> FoliaTaskId {
        let id = FoliaTaskId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn generation_valid(&self, owner: &FoliaOwner) -> bool {
        generation_valid_with(&self.revoked_before, owner)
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
        match target {
            TaskTarget::Entity { entity, retired } if self.retired_entities.contains(&entity) => {
                if let Some(cb) = retired {
                    self.pending_retired.push(PendingRetiredTask {
                        owner: owner.clone(),
                        task: cb,
                    });
                }
                Ok(FoliaTaskId(0))
            }
            target => {
                let id = self.alloc_id();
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
                Ok(id)
            }
        }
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
        let mut in_flight = lock_in_flight(&self.in_flight);
        let mut cancelled = false;
        for source in [TaskSource::Scheduled, TaskSource::Handle] {
            let key = (source, id);
            if in_flight
                .owners
                .get(&key)
                .is_some_and(|task_plugin| task_plugin == plugin)
            {
                in_flight.cancelled.insert(key);
                cancelled = true;
            }
        }
        if cancelled {
            Ok(())
        } else {
            Err(SdkError::TaskNotFound(id.0))
        }
    }
}

fn run_async_tasks(
    tasks: Vec<(FoliaTaskId, AsyncTask)>,
    handle: &FoliaSchedulerHandle,
    revoked_before: &Mutex<BTreeMap<String, u64>>,
    in_flight: &Mutex<InFlightTasks>,
) -> (usize, Vec<(FoliaTaskId, AsyncTask)>) {
    let mut reschedule = Vec::new();
    let mut ran = 0;
    for (id, task) in tasks {
        if in_flight_cancelled(in_flight, TaskSource::Scheduled, id) {
            continue;
        }
        let AsyncTask {
            owner,
            next_run_tick,
            period_ticks,
            callback,
        } = task;
        if !generation_valid_with(revoked_before, &owner) {
            continue;
        }
        let owned_handle = handle.owned_by(owner.plugin_name(), owner.generation());
        match callback {
            AsyncCallback::Once(cb) => {
                let _ = catch_unwind(AssertUnwindSafe(|| cb(&owned_handle)));
                ran += 1;
            }
            AsyncCallback::Repeating(mut cb) => {
                let mut task_handle = FoliaTaskHandle::new(id);
                let panicked =
                    catch_unwind(AssertUnwindSafe(|| cb(&mut task_handle, &owned_handle))).is_err();
                ran += 1;
                if panicked
                    || task_handle.is_cancelled()
                    || in_flight_cancelled(in_flight, TaskSource::Scheduled, id)
                    || !generation_valid_with(revoked_before, &owner)
                {
                    continue;
                }
                if let Some(period) = period_ticks {
                    reschedule.push((
                        id,
                        AsyncTask {
                            owner,
                            next_run_tick: next_run_tick.saturating_add(period),
                            period_ticks: Some(period),
                            callback: AsyncCallback::Repeating(cb),
                        },
                    ));
                }
            }
        }
    }
    (ran, reschedule)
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
    fn scheduled_and_handle_task_ids_do_not_collide() {
        let mut scheduler = BridgeFoliaScheduler::new();
        let mut host = LiveServerHost::new();
        let alpha = owner_for(&mut host, "alpha");
        let beta = owner_for(&mut host, "beta");
        let alpha_hits = Arc::new(AtomicU32::new(0));
        let beta_hits = Arc::new(AtomicU32::new(0));

        let hits = Arc::clone(&alpha_hits);
        let scheduled = GlobalRegionScheduler::run_at_fixed_rate(
            &mut scheduler,
            &alpha,
            1,
            1,
            Box::new(move |_, _| {
                hits.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .expect("scheduled repeating task");
        assert_eq!(scheduled, FoliaTaskId(1));

        let handle = scheduler.folia_handle().owned_by("beta", beta.generation());
        let hits = Arc::clone(&beta_hits);
        let submitted = handle
            .submit(
                FoliaTaskTarget::Global,
                Box::new(move |_| {
                    hits.fetch_add(1, Ordering::SeqCst);
                }),
            )
            .expect("handle submission");
        assert_eq!(submitted, FoliaTaskId(1));

        let due = scheduler.take_due_tasks(1);
        let outcome = due.run(&mut host);
        assert_eq!(alpha_hits.load(Ordering::SeqCst), 1);
        assert_eq!(beta_hits.load(Ordering::SeqCst), 1);
        assert_eq!(scheduler.cancel_plugin("beta"), 1);
        scheduler.finish_due(outcome);
        assert_eq!(scheduler.tick(2, &mut host), 1);
        assert_eq!(alpha_hits.load(Ordering::SeqCst), 2);
        assert_eq!(beta_hits.load(Ordering::SeqCst), 1);

        let mut scheduler = BridgeFoliaScheduler::new();
        let mut host = LiveServerHost::new();
        let gamma = owner_for(&mut host, "gamma");
        let delta = owner_for(&mut host, "delta");
        let gamma_hits = Arc::new(AtomicU32::new(0));
        let delta_hits = Arc::new(AtomicU32::new(0));
        let hits = Arc::clone(&gamma_hits);
        let scheduled = GlobalRegionScheduler::run(
            &mut scheduler,
            &gamma,
            Box::new(move |_| {
                hits.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .expect("gamma task");
        let handle = scheduler
            .folia_handle()
            .owned_by("delta", delta.generation());
        let hits = Arc::clone(&delta_hits);
        let submitted = handle
            .submit(
                FoliaTaskTarget::Global,
                Box::new(move |_| {
                    hits.fetch_add(1, Ordering::SeqCst);
                }),
            )
            .expect("delta handle task");
        assert_eq!(scheduled, submitted);
        let due = scheduler.take_due_tasks(1);
        assert_eq!(scheduler.cancel_plugin("gamma"), 1);
        let outcome = due.run(&mut host);
        assert_eq!(gamma_hits.load(Ordering::SeqCst), 0);
        assert_eq!(delta_hits.load(Ordering::SeqCst), 1);
        scheduler.finish_due(outcome);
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
