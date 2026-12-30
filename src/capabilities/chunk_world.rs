//! Bridge host adapter for worlds, chunk tickets and bounded pre-generation.

use std::collections::{BTreeMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};

use mod_api::{RuntimeGenerator, RuntimeLevel, RuntimeLevelError, ServerHost};
use sunrise_plugin_sdk::capabilities::HostTeardownToken;
use sunrise_plugin_sdk::chunk_world::{
    ChunkTicketId, ChunkTicketOwner, ChunkWorldConfig, ChunkWorldEngine, ChunkWorldHost,
    PregenJobId, PregenRequest, PregenStatus, WorldCreateOptions,
};
use sunrise_plugin_sdk::environment::Environment;
use sunrise_plugin_sdk::error::{ScheduleError, SdkError, SdkResult};
use sunrise_plugin_sdk::identity::WorldId;
use sunrise_plugin_sdk::plugin::owner_generation_ceiling;
use sunrise_plugin_sdk::spatial::{ChunkPos, Location};
use sunrise_plugin_sdk::world::{World, WorldUuid};
use sunrise_plugin_sdk::world_snapshot::{ResetPlan, WorldLifecycleHost, WorldSpec};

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
    pending_world_ops: VecDeque<PendingWorldOp>,
    lifecycle_worlds: BTreeMap<WorldId, LifecycleWorld>,
    native_worlds: BTreeMap<WorldId, WorldUuid>,
    lifecycle_errors: Vec<String>,
    last_owner: Option<ChunkTicketOwner>,
}

const MAX_FINISHED_PREGEN_JOBS: usize = 256;
const MAX_LIFECYCLE_ERRORS: usize = 64;

struct PendingLoad {
    owner: String,
    world: WorldId,
    chunk: ChunkPos,
}

enum PendingWorldOp {
    Open {
        id: String,
        level: RuntimeLevel,
        attempts: u8,
    },
    Unload {
        id: String,
    },
    Delete {
        id: String,
    },
}

struct LifecycleWorld {
    generator: Option<String>,
    seed: Option<i64>,
    environment: Environment,
    loaded: bool,
    uuid: WorldUuid,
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
            pending_world_ops: VecDeque::new(),
            lifecycle_worlds: BTreeMap::new(),
            native_worlds: BTreeMap::new(),
            lifecycle_errors: Vec::new(),
            last_owner: None,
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
            || self
                .lifecycle_worlds
                .get(world_id)
                .is_some_and(|world| world.loaded)
            || self.native_worlds.contains_key(world_id)
    }

    /// Synchronizes the WorldId to WorldUuid mapping with the server's open native levels.
    pub fn sync_native_worlds(&mut self, host: &dyn ServerHost) {
        let Ok(ids) = catch_unwind(AssertUnwindSafe(|| crate::host::worlds::world_ids(host)))
        else {
            return;
        };
        let mut synced = BTreeMap::new();
        for id in ids {
            let uuid = <ChunkWorldEngine as ChunkWorldHost>::world_uuid(&self.engine, &id)
                .or_else(|| self.lifecycle_worlds.get(&id).map(|world| world.uuid))
                .unwrap_or_else(|| WorldUuid::for_world_id(&id));
            synced.insert(id, uuid);
        }
        self.native_worlds = synced;
    }

    pub fn native_world_uuids(&self) -> &BTreeMap<WorldId, WorldUuid> {
        &self.native_worlds
    }

    pub fn pending_world_op_count(&self) -> usize {
        self.pending_world_ops.len()
    }

    pub fn take_lifecycle_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.lifecycle_errors)
    }

    fn record_lifecycle_error(&mut self, message: String) {
        if self.lifecycle_errors.len() >= MAX_LIFECYCLE_ERRORS {
            self.lifecycle_errors.remove(0);
        }
        self.lifecycle_errors.push(message);
    }

    fn world_is_known(&self, world_id: &WorldId) -> bool {
        self.lifecycle_worlds.contains_key(world_id)
            || self.native_worlds.contains_key(world_id)
            || self.engine.world_ids().contains(world_id)
            || self.engine.stored_world_ids().contains(world_id)
    }

    fn remove_pending_unload(&mut self, id: &str) -> bool {
        let before = self.pending_world_ops.len();
        self.pending_world_ops.retain(|op| match op {
            PendingWorldOp::Unload { id: other } => other != id,
            _ => true,
        });
        before != self.pending_world_ops.len()
    }

    fn queue_world_unload(&mut self, id: &str) {
        let had_pending_open = self
            .pending_world_ops
            .iter()
            .any(|op| matches!(op, PendingWorldOp::Open { id: other, .. } if other == id));
        self.pending_world_ops.retain(|op| match op {
            PendingWorldOp::Open { id: other, .. } if other == id => false,
            PendingWorldOp::Unload { id: other } if other == id => false,
            _ => true,
        });
        if !had_pending_open {
            self.pending_world_ops
                .push_back(PendingWorldOp::Unload { id: id.to_owned() });
        }
    }

    fn queue_world_delete(&mut self, id: &str) {
        self.pending_world_ops.retain(|op| match op {
            PendingWorldOp::Open { id: other, .. } if other == id => false,
            PendingWorldOp::Unload { id: other } if other == id => false,
            PendingWorldOp::Delete { id: other } if other == id => false,
            _ => true,
        });
        self.pending_world_ops
            .push_back(PendingWorldOp::Delete { id: id.to_owned() });
    }

    fn queue_world_open(&mut self, id: &str, level: RuntimeLevel) {
        if self.remove_pending_unload(id) {
            return;
        }
        self.pending_world_ops.push_back(PendingWorldOp::Open {
            id: id.to_owned(),
            level,
            attempts: 0,
        });
    }

    fn loaded_world_ids(&self) -> Vec<WorldId> {
        let mut ids = self.engine.world_ids();
        for (world, state) in &self.lifecycle_worlds {
            if state.loaded && !ids.contains(world) {
                ids.push(world.clone());
            }
        }
        for world in self.native_worlds.keys() {
            if !ids.contains(world) {
                ids.push(world.clone());
            }
        }
        ids
    }

    fn is_default_world(world_id: &WorldId) -> bool {
        matches!(
            world_id.key(),
            "overworld"
                | "minecraft:overworld"
                | "the_nether"
                | "minecraft:the_nether"
                | "the_end"
                | "minecraft:the_end"
        )
    }

    fn evacuation_target(&self, excluding: &WorldId) -> Option<WorldId> {
        let ids = self.loaded_world_ids();
        ids.iter()
            .find(|id| *id != excluding && id.key() == "minecraft:overworld")
            .or_else(|| {
                ids.iter()
                    .find(|id| *id != excluding && id.key() == "overworld")
            })
            .or_else(|| ids.iter().find(|id| *id != excluding))
            .cloned()
    }

    fn evacuate_players(&mut self, world_id: &WorldId) -> SdkResult<()> {
        let stranded = self.engine.players_in_world(world_id);
        if stranded.is_empty() {
            return Ok(());
        }
        let Some(target) = self.evacuation_target(world_id) else {
            return Err(SdkError::InvalidArgument(format!(
                "cannot evacuate {} player(s) from {world_id}: no other world is loaded",
                stranded.len()
            )));
        };
        for player in stranded {
            let location = Location::new(target.clone(), 0.0, 64.0, 0.0, 0.0, 0.0);
            self.engine.add_player(player, location);
        }
        Ok(())
    }

    fn has_levels_below(&self, world_id: &WorldId) -> bool {
        let prefix = format!("{}/", world_id.key());
        self.lifecycle_worlds
            .keys()
            .chain(self.native_worlds.keys())
            .any(|other| other.key().starts_with(&prefix))
            || self
                .engine
                .world_ids()
                .iter()
                .chain(self.engine.stored_world_ids().iter())
                .any(|other| other.key().starts_with(&prefix))
    }

    fn apply_world_ops(&mut self, host: &mut dyn ServerHost) -> usize {
        let mut applied = 0usize;
        while let Some(op) = self.pending_world_ops.pop_front() {
            match op {
                PendingWorldOp::Open {
                    id,
                    level,
                    attempts,
                } => {
                    let result = host.runtime_levels().open(&id, level.clone());
                    match result {
                        Ok(_) => applied += 1,
                        Err(RuntimeLevelError::AlreadyOpen) if attempts < 4 => {
                            self.pending_world_ops.push_back(PendingWorldOp::Open {
                                id,
                                level,
                                attempts: attempts.saturating_add(1),
                            });
                        }
                        Err(RuntimeLevelError::AlreadyOpen) => {
                            applied += 1;
                        }
                        Err(error) => {
                            self.record_lifecycle_error(format!(
                                "runtime_levels open {id} failed: {error:?}"
                            ));
                        }
                    }
                }
                PendingWorldOp::Unload { id } => match host.runtime_levels().unload(&id) {
                    Ok(()) | Err(RuntimeLevelError::NotOpen) => applied += 1,
                    Err(error) => {
                        self.record_lifecycle_error(format!(
                            "runtime_levels unload {id} failed: {error:?}"
                        ));
                    }
                },
                PendingWorldOp::Delete { id } => match host.runtime_levels().delete(&id) {
                    Ok(()) => applied += 1,
                    Err(error) => {
                        self.record_lifecycle_error(format!(
                            "runtime_levels delete {id} failed: {error:?}"
                        ));
                    }
                },
            }
        }
        applied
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
        let _ = self.apply_world_ops(host);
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

fn runtime_generator_for(name: Option<&str>) -> RuntimeGenerator {
    match name.map(str::trim) {
        None | Some("") => RuntimeGenerator::Flat,
        Some(value)
            if value.eq_ignore_ascii_case("flat")
                || value.eq_ignore_ascii_case("minecraft:flat") =>
        {
            RuntimeGenerator::Flat
        }
        Some(value)
            if value.eq_ignore_ascii_case("void")
                || value.eq_ignore_ascii_case("minecraft:void")
                || value.eq_ignore_ascii_case("the_void")
                || value.eq_ignore_ascii_case("minecraft:the_void") =>
        {
            RuntimeGenerator::Void
        }
        Some(value) => RuntimeGenerator::Mod(value.to_owned()),
    }
}

fn dimension_type_for_world(world_id: &WorldId) -> String {
    match world_id.key() {
        "overworld" | "minecraft:overworld" => "minecraft:overworld".to_owned(),
        "nether" | "the_nether" | "minecraft:the_nether" => "minecraft:the_nether".to_owned(),
        "end" | "the_end" | "minecraft:the_end" => "minecraft:the_end".to_owned(),
        _ if world_id.as_str().contains(':') => world_id.as_str().to_owned(),
        _ => "minecraft:overworld".to_owned(),
    }
}

fn dimension_type_for_environment(id: &WorldId, environment: Environment) -> String {
    match environment {
        Environment::Normal => "minecraft:overworld".to_owned(),
        Environment::Nether => "minecraft:the_nether".to_owned(),
        Environment::TheEnd => "minecraft:the_end".to_owned(),
        _ if id.as_str().contains(':') => id.as_str().to_owned(),
        _ => "minecraft:overworld".to_owned(),
    }
}

fn runtime_level_for(
    world_id: &WorldId,
    generator: Option<&str>,
    seed: Option<i64>,
) -> RuntimeLevel {
    RuntimeLevel::new(
        dimension_type_for_world(world_id),
        runtime_generator_for(generator),
        seed.unwrap_or(0),
    )
}

impl ChunkWorldHost for BridgeChunkWorldHost {
    fn create_world(
        &mut self,
        owner: &ChunkTicketOwner,
        world_id: &WorldId,
        options: WorldCreateOptions,
    ) -> SdkResult<WorldUuid> {
        self.check_owner(owner)?;
        if self.lifecycle_worlds.contains_key(world_id) {
            return Err(SdkError::InvalidArgument(format!(
                "world already exists: {world_id}"
            )));
        }
        let generator = options.generator.clone();
        let seed = options.seed;
        let uuid = <ChunkWorldEngine as ChunkWorldHost>::create_world(
            &mut self.engine,
            owner,
            world_id,
            options,
        )?;
        self.last_owner = Some(owner.clone());
        self.queue_world_open(
            world_id.as_str(),
            runtime_level_for(world_id, generator.as_deref(), seed),
        );
        Ok(uuid)
    }

    fn load_world(&mut self, owner: &ChunkTicketOwner, world_id: &WorldId) -> SdkResult<WorldUuid> {
        self.check_owner(owner)?;
        let uuid =
            <ChunkWorldEngine as ChunkWorldHost>::load_world(&mut self.engine, owner, world_id)?;
        self.last_owner = Some(owner.clone());
        let generator = self.engine.world_generator(world_id).map(str::to_owned);
        let seed = self.engine.world_seed(world_id);
        self.queue_world_open(
            world_id.as_str(),
            runtime_level_for(world_id, generator.as_deref(), seed),
        );
        Ok(uuid)
    }

    fn unload_world(&mut self, owner: &ChunkTicketOwner, world_id: &WorldId) -> SdkResult<bool> {
        self.check_owner(owner)?;
        let unloaded =
            <ChunkWorldEngine as ChunkWorldHost>::unload_world(&mut self.engine, owner, world_id)?;
        if unloaded {
            self.last_owner = Some(owner.clone());
            self.pending_loads.retain(|load| load.world != *world_id);
            self.queue_world_unload(world_id.as_str());
        }
        Ok(unloaded)
    }

    fn delete_world(&mut self, owner: &ChunkTicketOwner, world_id: &WorldId) -> SdkResult<bool> {
        self.check_owner(owner)?;
        let deleted =
            <ChunkWorldEngine as ChunkWorldHost>::delete_world(&mut self.engine, owner, world_id)?;
        if deleted {
            self.last_owner = Some(owner.clone());
            self.pending_loads.retain(|load| load.world != *world_id);
            self.lifecycle_worlds.remove(world_id);
            self.native_worlds.remove(world_id);
            self.queue_world_delete(world_id.as_str());
        }
        Ok(deleted)
    }

    fn world_uuid(&self, world_id: &WorldId) -> Option<WorldUuid> {
        <ChunkWorldEngine as ChunkWorldHost>::world_uuid(&self.engine, world_id)
            .or_else(|| self.lifecycle_worlds.get(world_id).map(|world| world.uuid))
            .or_else(|| self.native_worlds.get(world_id).copied())
    }

    fn world_id_by_uuid(&self, uuid: &WorldUuid) -> Option<WorldId> {
        <ChunkWorldEngine as ChunkWorldHost>::world_id_by_uuid(&self.engine, uuid)
            .or_else(|| {
                self.lifecycle_worlds
                    .iter()
                    .find(|(_, world)| world.uuid == *uuid)
                    .map(|(id, _)| id.clone())
            })
            .or_else(|| {
                self.native_worlds
                    .iter()
                    .find(|(_, world_uuid)| *world_uuid == uuid)
                    .map(|(id, _)| id.clone())
            })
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
        if !self.is_world_loaded(&request.world) {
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

impl WorldLifecycleHost for BridgeChunkWorldHost {
    fn provision(&mut self, spec: WorldSpec) -> SdkResult<WorldId> {
        if Self::is_default_world(&spec.id) {
            return Err(SdkError::InvalidArgument(format!(
                "world id {} is reserved by the server",
                spec.id
            )));
        }
        if self.world_is_known(&spec.id) {
            return Err(SdkError::InvalidArgument(format!(
                "world already exists: {}",
                spec.id
            )));
        }
        let uuid = WorldUuid::for_world_id(&spec.id);
        let dimension_type = dimension_type_for_environment(&spec.id, spec.environment);
        let level = RuntimeLevel::new(
            dimension_type,
            runtime_generator_for(spec.generator.as_deref()),
            spec.seed.unwrap_or(0),
        );
        self.lifecycle_worlds.insert(
            spec.id.clone(),
            LifecycleWorld {
                generator: spec.generator,
                seed: spec.seed,
                environment: spec.environment,
                loaded: true,
                uuid,
            },
        );
        self.pending_world_ops.push_back(PendingWorldOp::Open {
            id: spec.id.as_str().to_owned(),
            level,
            attempts: 0,
        });
        Ok(spec.id)
    }

    fn reset(&mut self, plan: ResetPlan) -> SdkResult<()> {
        if Self::is_default_world(&plan.world) {
            return Err(SdkError::InvalidArgument(format!(
                "cannot reset the reserved world {}",
                plan.world
            )));
        }
        if !self.world_is_known(&plan.world) {
            return Err(SdkError::InvalidArgument(format!(
                "world does not exist: {}",
                plan.world
            )));
        }
        if self.has_levels_below(&plan.world) {
            return Err(SdkError::InvalidArgument(format!(
                "cannot reset {}: levels below it exist",
                plan.world
            )));
        }
        self.evacuate_players(&plan.world)?;
        let (generator, existing_seed, environment) =
            if let Some(world) = self.lifecycle_worlds.get(&plan.world) {
                (world.generator.clone(), world.seed, world.environment)
            } else {
                (
                    self.engine.world_generator(&plan.world).map(str::to_owned),
                    self.engine.world_seed(&plan.world),
                    Environment::Normal,
                )
            };
        let seed = plan.seed.or(existing_seed);
        let generator = if plan.preserve_settings {
            generator
        } else if plan.regenerate {
            None
        } else {
            generator
        };
        if plan.regenerate {
            if let Some(owner) = self.last_owner.clone()
                && (self.engine.world_ids().contains(&plan.world)
                    || self.engine.stored_world_ids().contains(&plan.world))
            {
                let _ = <ChunkWorldEngine as ChunkWorldHost>::delete_world(
                    &mut self.engine,
                    &owner,
                    &plan.world,
                );
                let world = sunrise_plugin_sdk::world::MockWorld::new(plan.world.clone());
                let _ = self.engine.insert_world(world);
            }
            self.queue_world_delete(plan.world.as_str());
            let level = RuntimeLevel::new(
                dimension_type_for_environment(&plan.world, environment),
                runtime_generator_for(generator.as_deref()),
                seed.unwrap_or(0),
            );
            self.pending_world_ops.push_back(PendingWorldOp::Open {
                id: plan.world.as_str().to_owned(),
                level,
                attempts: 0,
            });
        } else {
            let level = RuntimeLevel::new(
                dimension_type_for_environment(&plan.world, environment),
                runtime_generator_for(generator.as_deref()),
                seed.unwrap_or(0),
            );
            self.queue_world_open(plan.world.as_str(), level);
        }
        self.lifecycle_worlds.insert(
            plan.world.clone(),
            LifecycleWorld {
                generator,
                seed,
                environment,
                loaded: true,
                uuid: WorldUuid::for_world_id(&plan.world),
            },
        );
        Ok(())
    }

    fn delete(&mut self, world: &WorldId) -> SdkResult<bool> {
        if Self::is_default_world(world) {
            return Err(SdkError::InvalidArgument(format!(
                "cannot delete the reserved world {world}"
            )));
        }
        if self.has_levels_below(world) {
            return Err(SdkError::InvalidArgument(format!(
                "cannot delete {world}: levels below it exist"
            )));
        }
        self.evacuate_players(world)?;
        let in_lifecycle = self.lifecycle_worlds.remove(world).is_some();
        let in_engine = self.engine.world_ids().contains(world)
            || self.engine.stored_world_ids().contains(world);
        if in_engine && let Some(owner) = self.last_owner.clone() {
            let _ =
                <ChunkWorldEngine as ChunkWorldHost>::delete_world(&mut self.engine, &owner, world);
        }
        if !in_lifecycle && !in_engine {
            return Ok(false);
        }
        self.pending_loads.retain(|load| load.world != *world);
        self.queue_world_delete(world.as_str());
        Ok(true)
    }
}
