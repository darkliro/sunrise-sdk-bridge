//! Scheduler seams: base test scheduler ticking and the unavailable Folia adapter.

use std::time::Duration;

use sunrise_plugin_sdk::entity::EntityId;
use sunrise_plugin_sdk::error::{ScheduleError, SdkError, SdkResult};
use sunrise_plugin_sdk::folia::{
    AsyncOnceTask, AsyncRepeatingTask, AsyncScheduler, EntityScheduler, FoliaOwner, FoliaTaskId,
    GlobalRegionScheduler, OnceTask, RegionScheduler, RepeatingTask,
};
use sunrise_plugin_sdk::identity::WorldId;
use sunrise_plugin_sdk::scheduler::{Scheduler, TestScheduler};
use sunrise_plugin_sdk::spatial::ChunkPos;

use crate::runtime::ActiveBridgeContext;

fn unsupported_schedule<T>() -> SdkResult<T> {
    Err(SdkError::Schedule(ScheduleError::Unsupported))
}

pub(crate) struct UnavailableFoliaScheduler;

impl GlobalRegionScheduler for UnavailableFoliaScheduler {
    fn run(&mut self, _owner: &FoliaOwner, _task: OnceTask) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_delayed(
        &mut self,
        _owner: &FoliaOwner,
        _delay: u64,
        _task: OnceTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_at_fixed_rate(
        &mut self,
        _owner: &FoliaOwner,
        _delay: u64,
        _period: u64,
        _task: RepeatingTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn cancel(&mut self, _owner: &FoliaOwner, _id: FoliaTaskId) -> SdkResult<()> {
        unsupported_schedule()
    }
}

impl RegionScheduler for UnavailableFoliaScheduler {
    fn run(
        &mut self,
        _owner: &FoliaOwner,
        _world: WorldId,
        _chunk: ChunkPos,
        _task: OnceTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_delayed(
        &mut self,
        _owner: &FoliaOwner,
        _world: WorldId,
        _chunk: ChunkPos,
        _delay: u64,
        _task: OnceTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_at_fixed_rate(
        &mut self,
        _owner: &FoliaOwner,
        _world: WorldId,
        _chunk: ChunkPos,
        _delay: u64,
        _period: u64,
        _task: RepeatingTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn cancel(&mut self, _owner: &FoliaOwner, _id: FoliaTaskId) -> SdkResult<()> {
        unsupported_schedule()
    }
}

impl EntityScheduler for UnavailableFoliaScheduler {
    fn run(
        &mut self,
        _owner: &FoliaOwner,
        _entity: EntityId,
        _task: OnceTask,
        _retired: Option<OnceTask>,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_delayed(
        &mut self,
        _owner: &FoliaOwner,
        _entity: EntityId,
        _delay: u64,
        _task: OnceTask,
        _retired: Option<OnceTask>,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_at_fixed_rate(
        &mut self,
        _owner: &FoliaOwner,
        _entity: EntityId,
        _delay: u64,
        _period: u64,
        _task: RepeatingTask,
        _retired: Option<OnceTask>,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn cancel(&mut self, _owner: &FoliaOwner, _id: FoliaTaskId) -> SdkResult<()> {
        unsupported_schedule()
    }
}

impl AsyncScheduler for UnavailableFoliaScheduler {
    fn run_now(&mut self, _owner: &FoliaOwner, _task: AsyncOnceTask) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_delayed(
        &mut self,
        _owner: &FoliaOwner,
        _delay: Duration,
        _task: AsyncOnceTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_at_fixed_rate(
        &mut self,
        _owner: &FoliaOwner,
        _delay: Duration,
        _period: Duration,
        _task: AsyncRepeatingTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn cancel(&mut self, _owner: &FoliaOwner, _id: FoliaTaskId) -> SdkResult<()> {
        unsupported_schedule()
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
    use super::*;

    #[test]
    fn scheduler_drive_advances_base_scheduler() {
        let mut scheduler = TestScheduler::new();
        assert_eq!(tick_scheduler(&mut scheduler), 1);
        assert_eq!(Scheduler::current_tick(&scheduler), 1);
    }

    #[test]
    fn unavailable_folia_scheduler_returns_typed_unsupported() {
        let error = unsupported_schedule::<()>().expect_err("unavailable scheduler must refuse");
        assert!(matches!(
            error,
            SdkError::Schedule(ScheduleError::Unsupported)
        ));
    }
}
