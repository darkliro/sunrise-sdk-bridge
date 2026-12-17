//! Bridge host adapter for worlds, chunk tickets and bounded pre-generation.

use std::collections::{BTreeMap, VecDeque};

use mod_api::ServerHost;
use sunrise_plugin_sdk::capabilities::HostTeardownToken;
use sunrise_plugin_sdk::chunk_world::{
    ChunkTicketId, ChunkTicketOwner, ChunkWorldConfig, ChunkWorldEngine, ChunkWorldHost,
    PregenJobId, PregenRequest, PregenStatus, WorldCreateOptions,
};
use sunrise_plugin_sdk::error::{ScheduleError, SdkError, SdkResult};
use sunrise_plugin_sdk::identity::WorldId;
use sunrise_plugin_sdk::plugin::owner_generation_ceiling;
use sunrise_plugin_sdk::spatial::ChunkPos;
use sunrise_plugin_sdk::world::{World, WorldUuid};

struct BridgePregenJob {
    plugin: String,
    generation: u64,
    world: WorldId,
    min: ChunkPos,
    width: u64,
    total: u64,
    processed: u64,
    status: PregenStatus,
}

pub struct BridgeChunkWorldHost {
    engine: ChunkWorldEngine,
    config: ChunkWorldConfig,
    jobs: BTreeMap<PregenJobId, BridgePregenJob>,
    queue: VecDeque<PregenJobId>,
    next_job_id: u64,
    revoked_before: BTreeMap<String, u64>,
    pending_loads: VecDeque<PendingLoad>,
}

const MAX_FINISHED_PREGEN_JOBS: usize = 256;

struct PendingLoad {
    owner: String,
    world: WorldId,
    chunk: ChunkPos,
}

impl Default for BridgeChunkWorldHost {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeChunkWorldHost {
    pub fn new() -> Self {
        Self::with_config(ChunkWorldConfig::default())
    }

    pub fn with_config(config: ChunkWorldConfig) -> Self {
        Self {
            engine: ChunkWorldEngine::with_config(config.clone()),
            config,
            jobs: BTreeMap::new(),
            queue: VecDeque::new(),
            next_job_id: 1,
            revoked_before: BTreeMap::new(),
            pending_loads: VecDeque::new(),
        }
    }

    pub fn config(&self) -> &ChunkWorldConfig {
        &self.config
    }

    pub fn engine(&self) -> &ChunkWorldEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut ChunkWorldEngine {
        &mut self.engine
    }

    pub fn world_uuid_for_id(id: &WorldId) -> WorldUuid {
        WorldUuid::for_world_id(id)
    }

    pub fn is_world_loaded(&self, world_id: &WorldId) -> bool {
        self.engine.is_world_loaded(world_id)
    }

    pub fn pending_job_count(&self) -> usize {
        self.jobs
            .values()
            .filter(|job| {
                matches!(
                    job.status,
                    PregenStatus::Queued | PregenStatus::Running { .. }
                )
            })
            .count()
    }

    /// Removes every chunk ticket and pregen job owned by `plugin` and revokes its generation.
    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        let tickets = self.engine.revoke_tickets(plugin);
        self.pending_loads.retain(|load| load.owner != plugin);
        let job_ids: Vec<PregenJobId> = self
            .jobs
            .iter()
            .filter(|(_, job)| job.plugin == plugin)
            .map(|(id, _)| *id)
            .collect();
        let jobs = job_ids.len();
        for id in job_ids {
            self.jobs.remove(&id);
        }
        self.queue.retain(|id| self.jobs.contains_key(id));
        self.revoked_before
            .insert(plugin.to_owned(), owner_generation_ceiling());
        tickets + jobs
    }

    fn prune_finished_jobs(&mut self) {
        let mut finished_ids = Vec::new();
        for (id, job) in &self.jobs {
            if matches!(
                job.status,
                PregenStatus::Completed | PregenStatus::Cancelled | PregenStatus::Failed(_)
            ) {
                finished_ids.push(*id);
            }
        }
        if finished_ids.len() <= MAX_FINISHED_PREGEN_JOBS {
            return;
        }
        let excess = finished_ids.len() - MAX_FINISHED_PREGEN_JOBS;
        for id in finished_ids.into_iter().take(excess) {
            self.jobs.remove(&id);
        }
    }

    /// Advances bounded pre-generation by one configured tick budget.
    pub fn tick_pregen(&mut self) -> usize {
        let budget = self.config.chunk_gen_tick_budget;
        let mut processed = 0u32;
        while processed < budget {
            while let Some(front) = self.queue.front().copied() {
                let active = self.jobs.get(&front).is_some_and(|job| {
                    matches!(
                        job.status,
                        PregenStatus::Queued | PregenStatus::Running { .. }
                    )
                });
                if active {
                    break;
                }
                self.queue.pop_front();
            }
            let Some(job_id) = self.queue.front().copied() else {
                break;
            };
            let Some(job) = self.jobs.get(&job_id) else {
                self.queue.pop_front();
                continue;
            };
            let world = job.world.clone();
            let owner = job.plugin.clone();
            let min = job.min;
            let width = job.width;
            let index = job.processed;
            if !self.engine.is_world_loaded(&world) {
                if let Some(job) = self.jobs.get_mut(&job_id) {
                    job.status = PregenStatus::Failed(format!("world {world} is not loaded"));
                }
                self.queue.pop_front();
                continue;
            }
            let col = (index % width) as i32;
            let row = (index / width) as i32;
            let chunk = ChunkPos::new(min.x.saturating_add(col), min.z.saturating_add(row));
            match self.engine.load_chunk_for_player(&world, chunk) {
                Ok(()) => {
                    self.pending_loads.push_back(PendingLoad {
                        owner: owner.clone(),
                        world,
                        chunk,
                    });
                    processed = processed.saturating_add(1);
                    let mut completed = false;
                    if let Some(job) = self.jobs.get_mut(&job_id) {
                        job.processed = job.processed.saturating_add(1);
                        if job.processed >= job.total {
                            job.status = PregenStatus::Completed;
                            completed = true;
                        } else {
                            job.status = PregenStatus::Running {
                                processed: job.processed,
                                total: job.total,
                            };
                        }
                    }
                    if completed {
                        self.queue.pop_front();
                    }
                }
                Err(error) => {
                    if let Some(job) = self.jobs.get_mut(&job_id) {
                        job.status = PregenStatus::Failed(format!("chunk load failed: {error:?}"));
                    }
                    self.queue.pop_front();
                    break;
                }
            }
        }
        self.prune_finished_jobs();
        processed as usize
    }

    fn check_owner(&self, owner: &ChunkTicketOwner) -> SdkResult<()> {
        if self
            .revoked_before
            .get(owner.plugin_name())
            .is_some_and(|cutoff| owner.generation() <= *cutoff)
        {
            Err(SdkError::Schedule(ScheduleError::OwnerRevoked))
        } else {
            Ok(())
        }
    }

    pub fn load_chunk_native(
        host: &mut dyn ServerHost,
        world_id: &WorldId,
        chunk: ChunkPos,
    ) -> SdkResult<()> {
        let Some(level) = crate::host::worlds::level_for_world(&*host, world_id) else {
            return Err(SdkError::InvalidArgument(format!(
                "chunk world {world_id} is not loaded"
            )));
        };
        level
            .load_chunk(&mut *host, [chunk.x, chunk.z])
            .map_err(|error| {
                SdkError::Unsupported(format!("chunk load at {chunk:?} failed: {error:?}"))
            })
    }

    /// Loads every pending chunk through the native server.
    pub fn flush_to(&mut self, host: &mut dyn ServerHost) -> usize {
        let mut loaded = 0;
        while let Some(load) = self.pending_loads.pop_front() {
            if let Some(level) = crate::host::worlds::level_for_world(&*host, &load.world)
                && level
                    .load_chunk(&mut *host, [load.chunk.x, load.chunk.z])
                    .is_ok()
            {
                loaded += 1;
            }
        }
        loaded
    }

    pub fn apply_to(&mut self, host: &mut dyn ServerHost) -> usize {
        self.flush_to(host)
    }
}

impl ChunkWorldHost for BridgeChunkWorldHost {
    fn create_world(
        &mut self,
        owner: &ChunkTicketOwner,
        world_id: &WorldId,
        options: WorldCreateOptions,
    ) -> SdkResult<WorldUuid> {
        self.check_owner(owner)?;
        <ChunkWorldEngine as ChunkWorldHost>::create_world(
            &mut self.engine,
            owner,
            world_id,
            options,
        )
    }

    fn load_world(&mut self, owner: &ChunkTicketOwner, world_id: &WorldId) -> SdkResult<WorldUuid> {
        self.check_owner(owner)?;
        <ChunkWorldEngine as ChunkWorldHost>::load_world(&mut self.engine, owner, world_id)
    }

    fn unload_world(&mut self, owner: &ChunkTicketOwner, world_id: &WorldId) -> SdkResult<bool> {
        self.check_owner(owner)?;
        let unloaded =
            <ChunkWorldEngine as ChunkWorldHost>::unload_world(&mut self.engine, owner, world_id)?;
        if unloaded {
            self.pending_loads.retain(|load| load.world != *world_id);
        }
        Ok(unloaded)
    }

    fn delete_world(&mut self, owner: &ChunkTicketOwner, world_id: &WorldId) -> SdkResult<bool> {
        self.check_owner(owner)?;
        let deleted =
            <ChunkWorldEngine as ChunkWorldHost>::delete_world(&mut self.engine, owner, world_id)?;
        if deleted {
            self.pending_loads.retain(|load| load.world != *world_id);
        }
        Ok(deleted)
    }

    fn world_uuid(&self, world_id: &WorldId) -> Option<WorldUuid> {
        <ChunkWorldEngine as ChunkWorldHost>::world_uuid(&self.engine, world_id)
    }

    fn world_id_by_uuid(&self, uuid: &WorldUuid) -> Option<WorldId> {
        <ChunkWorldEngine as ChunkWorldHost>::world_id_by_uuid(&self.engine, uuid)
    }

    fn with_world_by_uuid(&mut self, uuid: &WorldUuid, f: &mut dyn FnMut(&mut dyn World)) -> bool {
        <ChunkWorldEngine as ChunkWorldHost>::with_world_by_uuid(&mut self.engine, uuid, f)
    }

    fn add_chunk_ticket(
        &mut self,
        owner: &ChunkTicketOwner,
        world_id: &WorldId,
        chunk: ChunkPos,
    ) -> SdkResult<ChunkTicketId> {
        self.check_owner(owner)?;
        let ticket = <ChunkWorldEngine as ChunkWorldHost>::add_chunk_ticket(
            &mut self.engine,
            owner,
            world_id,
            chunk,
        )?;
        self.pending_loads.push_back(PendingLoad {
            owner: owner.plugin_name().to_owned(),
            world: world_id.clone(),
            chunk,
        });
        Ok(ticket)
    }

    fn remove_chunk_ticket(
        &mut self,
        owner: &ChunkTicketOwner,
        ticket: ChunkTicketId,
    ) -> SdkResult<()> {
        self.check_owner(owner)?;
        <ChunkWorldEngine as ChunkWorldHost>::remove_chunk_ticket(&mut self.engine, owner, ticket)
    }

    fn ticket_count(&self, owner: &ChunkTicketOwner) -> usize {
        <ChunkWorldEngine as ChunkWorldHost>::ticket_count(&self.engine, owner)
    }

    fn is_chunk_generated(&self, world_id: &WorldId, chunk: ChunkPos) -> bool {
        <ChunkWorldEngine as ChunkWorldHost>::is_chunk_generated(&self.engine, world_id, chunk)
    }

    fn loaded_chunks(&self, world_id: &WorldId) -> Vec<ChunkPos> {
        <ChunkWorldEngine as ChunkWorldHost>::loaded_chunks(&self.engine, world_id)
    }

    fn start_pregen(
        &mut self,
        owner: &ChunkTicketOwner,
        request: PregenRequest,
    ) -> SdkResult<PregenJobId> {
        self.check_owner(owner)?;
        if !self.engine.is_world_loaded(&request.world) {
            return Err(SdkError::InvalidArgument(format!(
                "chunk world {} is not loaded",
                request.world
            )));
        }
        if request.min.x > request.max.x || request.min.z > request.max.z {
            return Err(SdkError::InvalidArgument(format!(
                "pregen chunk bounds must be ordered: {:?} is not before {:?}",
                request.min, request.max
            )));
        }
        let width = u64::try_from(i64::from(request.max.x) - i64::from(request.min.x) + 1)
            .ok()
            .filter(|width| *width > 0)
            .ok_or_else(|| SdkError::InvalidArgument("pregen area is too large".to_owned()))?;
        let depth = u64::try_from(i64::from(request.max.z) - i64::from(request.min.z) + 1)
            .ok()
            .filter(|depth| *depth > 0)
            .ok_or_else(|| SdkError::InvalidArgument("pregen area is too large".to_owned()))?;
        let total = width
            .checked_mul(depth)
            .ok_or_else(|| SdkError::InvalidArgument("pregen area is too large".to_owned()))?;
        let active = self.pending_job_count();
        if active >= self.config.max_queued_pregen_jobs {
            return Err(SdkError::Schedule(ScheduleError::QueueFull {
                pending: active,
                cap: self.config.max_queued_pregen_jobs,
            }));
        }
        let id = PregenJobId(self.next_job_id);
        self.next_job_id = self.next_job_id.saturating_add(1);
        self.jobs.insert(
            id,
            BridgePregenJob {
                plugin: owner.plugin_name().to_owned(),
                generation: owner.generation(),
                world: request.world,
                min: request.min,
                width,
                total,
                processed: 0,
                status: PregenStatus::Queued,
            },
        );
        self.queue.push_back(id);
        self.prune_finished_jobs();
        Ok(id)
    }

    fn cancel_pregen(&mut self, owner: &ChunkTicketOwner, job: PregenJobId) -> SdkResult<()> {
        self.check_owner(owner)?;
        let remove_from_queue = {
            let Some(entry) = self.jobs.get_mut(&job) else {
                return Err(SdkError::TaskNotFound(job.0));
            };
            if entry.plugin != owner.plugin_name() || entry.generation != owner.generation() {
                return Err(SdkError::PermissionDenied {
                    node: format!("pregen job {}", job.0),
                });
            }
            if matches!(
                &entry.status,
                PregenStatus::Completed | PregenStatus::Failed(_)
            ) {
                return Err(SdkError::InvalidArgument(format!(
                    "pregen job {} is already finished",
                    job.0
                )));
            }
            if matches!(
                &entry.status,
                PregenStatus::Queued | PregenStatus::Running { .. }
            ) {
                entry.status = PregenStatus::Cancelled;
                true
            } else {
                false
            }
        };
        if remove_from_queue {
            self.queue.retain(|id| *id != job);
        }
        self.prune_finished_jobs();
        Ok(())
    }

    fn pregen_status(&self, job: PregenJobId) -> Option<PregenStatus> {
        self.jobs.get(&job).map(|job| job.status.clone())
    }

    fn cleanup_plugin(&mut self, _token: &HostTeardownToken, plugin: &str) -> usize {
        BridgeChunkWorldHost::cleanup_plugin(self, plugin)
    }
}
