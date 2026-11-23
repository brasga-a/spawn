//! Systems, ordered stages and the deterministic scheduler (ADR-0011 §5–§7).
//!
//! Execution is single-threaded (`SPN-INV-047`): the job system of ADR-0012
//! (`spawn-jobs`) does not exist yet. The conflict graph is already built so
//! [`Schedule::parallel_batches`] shows which systems a parallel executor
//! may overlap; running them in parallel will not change results because
//! commands are applied in system order.

use std::fmt;
use std::panic::Location;

use crate::access::{Access, AccessKey, AccessMode};
use crate::borrow::{ComponentRef, Res, ResMut};
use crate::bundle::Bundle;
use crate::commands::Commands;
use crate::component::Component;
use crate::entity::Entity;
use crate::error::{EcsError, EcsErrorKind};
use crate::query::{Query, QueryData, QueryFilter};
use crate::world::{Resource, World};

type SystemFn = Box<dyn FnMut(&mut SystemCtx<'_>) -> Result<(), EcsError>>;

/// A system: a named function over the world, its declared data access, its
/// stage and its ordering constraints.
///
/// ```
/// use spawn_ecs::{Component, SystemDescriptor};
///
/// struct Position(f32);
/// impl Component for Position {}
/// struct Velocity(f32);
/// impl Component for Velocity {}
///
/// let integrate = SystemDescriptor::new("integrate", |ctx| {
///     ctx.query::<(&mut Position, &Velocity)>()?
///         .for_each(|(mut position, velocity)| position.0 += velocity.0)
/// })
/// .in_stage("update")
/// .writes::<Position>()
/// .reads::<Velocity>();
/// ```
pub struct SystemDescriptor {
    name: &'static str,
    stage: Option<&'static str>,
    access: Access,
    before: Vec<&'static str>,
    after: Vec<&'static str>,
    run: SystemFn,
}

impl fmt::Debug for SystemDescriptor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemDescriptor")
            .field("name", &self.name)
            .field("stage", &self.stage)
            .field("access", &self.access)
            .field("before", &self.before)
            .field("after", &self.after)
            .finish_non_exhaustive()
    }
}

impl SystemDescriptor {
    /// Creates a system named `name` (unique within its schedule) that runs
    /// `system`. It touches no data until access is declared.
    pub fn new<F>(name: &'static str, system: F) -> Self
    where
        F: FnMut(&mut SystemCtx<'_>) -> Result<(), EcsError> + 'static,
    {
        Self {
            name,
            stage: None,
            access: Access::new(),
            before: Vec::new(),
            after: Vec::new(),
            run: Box::new(system),
        }
    }

    /// Runs the system in `stage` (default: the schedule's first stage).
    #[must_use]
    pub fn in_stage(mut self, stage: &'static str) -> Self {
        self.stage = Some(stage);
        self
    }

    /// Declares read access to component `T`.
    #[must_use]
    pub fn reads<T: Component>(mut self) -> Self {
        self.access
            .add(AccessKey::component::<T>(), AccessMode::Read);
        self
    }

    /// Declares write access to component `T` (implies read).
    #[must_use]
    pub fn writes<T: Component>(mut self) -> Self {
        self.access
            .add(AccessKey::component::<T>(), AccessMode::Write);
        self
    }

    /// Declares read access to resource `R`.
    #[must_use]
    pub fn reads_resource<R: Resource>(mut self) -> Self {
        self.access
            .add(AccessKey::resource::<R>(), AccessMode::Read);
        self
    }

    /// Declares write access to resource `R` (implies read).
    #[must_use]
    pub fn writes_resource<R: Resource>(mut self) -> Self {
        self.access
            .add(AccessKey::resource::<R>(), AccessMode::Write);
        self
    }

    /// Runs this system before `other` (which may be in a later stage).
    #[must_use]
    pub fn before(mut self, other: &'static str) -> Self {
        self.before.push(other);
        self
    }

    /// Runs this system after `other` (which may be in an earlier stage).
    #[must_use]
    pub fn after(mut self, other: &'static str) -> Self {
        self.after.push(other);
        self
    }

    /// Name of the system.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Declared data access.
    pub const fn access(&self) -> &Access {
        &self.access
    }
}

struct SystemEntry {
    name: &'static str,
    stage: usize,
    access: Access,
    before: Vec<&'static str>,
    after: Vec<&'static str>,
    run: SystemFn,
    last_run: u64,
    commands: Commands,
}

/// What a running system sees: the world through its declared access, its
/// own command buffer and its change-detection baseline.
pub struct SystemCtx<'a> {
    world: &'a World,
    access: &'a Access,
    name: &'static str,
    last_run: u64,
    commands: &'a mut Commands,
}

impl<'a> SystemCtx<'a> {
    /// Name of the running system.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Change tick of this system's previous run (`0` on its first run):
    /// the baseline of [`crate::Changed`] and [`crate::Added`] filters.
    pub const fn last_run(&self) -> u64 {
        self.last_run
    }

    /// Change tick of this run.
    pub const fn change_tick(&self) -> u64 {
        self.world.change_tick()
    }

    /// Whether `entity` is alive.
    pub fn is_alive(&self, entity: Entity) -> bool {
        self.world.is_alive(entity)
    }

    /// Unfiltered query; see [`SystemCtx::query_filtered`].
    ///
    /// # Errors
    ///
    /// As [`SystemCtx::query_filtered`].
    #[track_caller]
    pub fn query<Q: QueryData>(&self) -> Result<Query<'a, Q>, EcsError> {
        self.query_filtered::<Q, ()>()
    }

    /// Query whose change filters compare against [`SystemCtx::last_run`].
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::UndeclaredAccess`] if the query touches undeclared
    /// data and [`EcsErrorKind::QueryAliasing`] for aliasing queries.
    #[track_caller]
    pub fn query_filtered<Q: QueryData, F: QueryFilter>(
        &self,
    ) -> Result<Query<'a, Q, F>, EcsError> {
        let mut denied: Option<(AccessKey, AccessMode)> = None;
        let mut check = |key: AccessKey, mode: AccessMode| {
            if denied.is_none() && !self.access.allows(&key, mode) {
                denied = Some((key, mode));
            }
        };
        Q::visit_access(&mut check);
        F::visit_access(&mut check);
        if let Some((key, mode)) = denied {
            return Err(self.undeclared(key, mode));
        }
        Query::new(self.world, self.last_run)
    }

    /// Borrows component `T` of `entity` (declared read access required).
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::UndeclaredAccess`] or the errors of [`World::get`].
    #[track_caller]
    pub fn get<T: Component>(&self, entity: Entity) -> Result<ComponentRef<'a, T>, EcsError> {
        self.require(AccessKey::component::<T>(), AccessMode::Read)?;
        self.world.get::<T>(entity)
    }

    /// Borrows resource `R` (declared read access required).
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::UndeclaredAccess`] or the errors of [`World::resource`].
    #[track_caller]
    pub fn resource<R: Resource>(&self) -> Result<Res<'a, R>, EcsError> {
        self.require(AccessKey::resource::<R>(), AccessMode::Read)?;
        self.world.resource::<R>()
    }

    /// Mutably borrows resource `R` (declared write access required).
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::UndeclaredAccess`] or the errors of
    /// [`World::resource_mut`].
    #[track_caller]
    pub fn resource_mut<R: Resource>(&self) -> Result<ResMut<'a, R>, EcsError> {
        self.require(AccessKey::resource::<R>(), AccessMode::Write)?;
        self.world.resource_mut::<R>()
    }

    /// Records spawning an entity with `bundle` at the end of the stage.
    ///
    /// # Errors
    ///
    /// As [`Commands::spawn`].
    #[track_caller]
    pub fn spawn<B: Bundle>(&mut self, bundle: B) -> Result<Entity, EcsError> {
        self.commands.spawn(self.world, bundle)
    }

    /// Records despawning `entity` at the end of the stage.
    pub fn despawn(&mut self, entity: Entity) {
        self.commands.despawn(entity);
    }

    /// Records inserting `bundle` on `entity` at the end of the stage.
    pub fn insert<B: Bundle>(&mut self, entity: Entity, bundle: B) {
        self.commands.insert(entity, bundle);
    }

    /// Records removing bundle `B` from `entity` at the end of the stage.
    pub fn remove<B: Bundle>(&mut self, entity: Entity) {
        self.commands.remove::<B>(entity);
    }

    #[track_caller]
    fn require(&self, key: AccessKey, mode: AccessMode) -> Result<(), EcsError> {
        if self.access.allows(&key, mode) {
            Ok(())
        } else {
            Err(self.undeclared(key, mode))
        }
    }

    #[track_caller]
    fn undeclared(&self, key: AccessKey, mode: AccessMode) -> EcsError {
        let mode = match mode {
            AccessMode::Read => "read",
            AccessMode::Write => "write",
        };
        EcsError::new(EcsErrorKind::UndeclaredAccess).with_detail(format!(
            "system `{}` did not declare {mode} access to {key:?}",
            self.name
        ))
    }
}

/// Ordered stages of systems run over a world.
///
/// Order is explicit and stable (`SPN-INV-046`): stages run in declaration
/// order; inside a stage, systems run in insertion order unless `before` /
/// `after` constraints require otherwise (ties broken by insertion order).
/// Each stage ends with a sync point that applies every system's commands in
/// system order.
///
/// Change ticks: the world tick advances before every system and at every
/// sync point. A system's [`crate::Changed`] filter therefore sees every
/// change made since its previous run started, except its own direct writes;
/// it does see the structural changes of its own commands.
pub struct Schedule {
    stages: Vec<&'static str>,
    systems: Vec<SystemEntry>,
    /// Per stage, system indices in run order; `None` until built.
    order: Option<Vec<Vec<usize>>>,
}

impl fmt::Debug for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.systems.iter().map(|system| system.name).collect();
        f.debug_struct("Schedule")
            .field("stages", &self.stages)
            .field("systems", &names)
            .field("built", &self.order.is_some())
            .finish()
    }
}

#[track_caller]
fn invalid(detail: String) -> EcsError {
    EcsError::new(EcsErrorKind::InvalidSchedule).with_detail(detail)
}

impl Schedule {
    /// Creates a schedule with `stages`, run in this order.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::InvalidSchedule`] if `stages` is empty or repeats a name.
    #[track_caller]
    pub fn new(stages: &[&'static str]) -> Result<Self, EcsError> {
        if stages.is_empty() {
            return Err(invalid("a schedule needs at least one stage".to_owned()));
        }
        for (index, stage) in stages.iter().enumerate() {
            if stages.iter().take(index).any(|earlier| earlier == stage) {
                return Err(invalid(format!("duplicate stage `{stage}`")));
            }
        }
        Ok(Self {
            stages: stages.to_vec(),
            systems: Vec::new(),
            order: None,
        })
    }

    /// Adds `system`.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::InvalidSchedule`] if its stage is unknown or its name
    /// is already used.
    #[track_caller]
    pub fn add_system(&mut self, system: SystemDescriptor) -> Result<(), EcsError> {
        let stage_name = system
            .stage
            .unwrap_or_else(|| self.stages.first().copied().unwrap_or(""));
        let Some(stage) = self.stages.iter().position(|stage| *stage == stage_name) else {
            return Err(invalid(format!(
                "system `{}` uses unknown stage `{stage_name}`",
                system.name
            )));
        };
        if self
            .systems
            .iter()
            .any(|existing| existing.name == system.name)
        {
            return Err(invalid(format!("duplicate system name `{}`", system.name)));
        }
        self.systems.push(SystemEntry {
            name: system.name,
            stage,
            access: system.access,
            before: system.before,
            after: system.after,
            run: system.run,
            last_run: 0,
            commands: Commands::new(),
        });
        self.order = None;
        Ok(())
    }

    /// Resolves the run order. Called by [`Schedule::run`] when needed.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::InvalidSchedule`] for an unknown ordering target, a
    /// constraint that contradicts stage order, or a cycle.
    #[track_caller]
    pub fn build(&mut self) -> Result<(), EcsError> {
        if self.order.is_none() {
            let caller = Location::caller();
            self.order = Some(self.resolve_order().map_err(|error| error.at(caller))?);
        }
        Ok(())
    }

    /// System names in run order, stage by stage.
    ///
    /// # Errors
    ///
    /// As [`Schedule::build`].
    #[track_caller]
    pub fn order(&mut self) -> Result<Vec<&'static str>, EcsError> {
        self.build()?;
        let mut names = Vec::with_capacity(self.systems.len());
        for stage in self.order.iter().flatten() {
            for &index in stage {
                if let Some(system) = self.systems.get(index) {
                    names.push(system.name);
                }
            }
        }
        Ok(names)
    }

    /// Groups of consecutive systems (in run order, per stage) with no data
    /// conflict and no ordering constraint between them: what a parallel
    /// executor may run at the same time. Execution today is sequential.
    ///
    /// # Errors
    ///
    /// As [`Schedule::build`].
    #[track_caller]
    pub fn parallel_batches(&mut self) -> Result<Vec<Vec<&'static str>>, EcsError> {
        self.build()?;
        let mut batches = Vec::new();
        for stage in self.order.iter().flatten() {
            let mut batch: Vec<&SystemEntry> = Vec::new();
            for system in stage.iter().filter_map(|&index| self.systems.get(index)) {
                let joins = batch.iter().all(|member| {
                    !member.access.conflicts_with(&system.access) && !ordered(member, system)
                });
                if !joins && !batch.is_empty() {
                    batches.push(batch.iter().map(|member| member.name).collect());
                    batch.clear();
                }
                batch.push(system);
            }
            if !batch.is_empty() {
                batches.push(batch.iter().map(|member| member.name).collect());
            }
        }
        Ok(batches)
    }

    /// Runs every stage once over `world`.
    ///
    /// A system error stops the run: commands recorded in the failing stage
    /// are dropped (structural changes of earlier stages remain), and the
    /// error is returned as [`EcsErrorKind::SystemFailed`] naming the system.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::SystemFailed`], schedule errors from
    /// [`Schedule::build`], or the first failing command of a sync point
    /// (after all commands of that sync point ran).
    #[track_caller]
    pub fn run(&mut self, world: &mut World) -> Result<(), EcsError> {
        self.build()?;
        let Self { systems, order, .. } = self;
        for stage in order.iter().flatten() {
            for &index in stage {
                let tick = world.increment_change_tick();
                let Some(SystemEntry {
                    name,
                    access,
                    run,
                    last_run,
                    commands,
                    ..
                }) = systems.get_mut(index)
                else {
                    continue;
                };
                let mut ctx = SystemCtx {
                    world,
                    access,
                    name,
                    last_run: *last_run,
                    commands,
                };
                let result = run(&mut ctx);
                *last_run = tick;
                if let Err(error) = result {
                    let failed = EcsError::new(EcsErrorKind::SystemFailed)
                        .with_detail(format!("system `{name}`"))
                        .with_cause(&error);
                    for &member in stage {
                        if let Some(system) = systems.get_mut(member) {
                            system.commands.clear();
                        }
                    }
                    return Err(failed);
                }
            }
            // Sync point: structural changes become visible, in system order.
            world.increment_change_tick();
            let mut first_error = None;
            for &index in stage {
                if let Some(system) = systems.get_mut(index)
                    && let Err(error) = system.commands.apply(world)
                    && first_error.is_none()
                {
                    first_error = Some(error);
                }
            }
            if let Some(error) = first_error {
                return Err(error);
            }
        }
        world.increment_change_tick();
        Ok(())
    }

    #[track_caller]
    fn resolve_order(&self) -> Result<Vec<Vec<usize>>, EcsError> {
        let find = |name: &str, from: &str| {
            self.systems
                .iter()
                .position(|system| system.name == name)
                .ok_or_else(|| {
                    invalid(format!(
                        "system `{from}` is ordered against unknown system `{name}`"
                    ))
                })
        };
        // Edges `first -> second` within a stage.
        let mut edges: Vec<(usize, usize)> = Vec::new();
        for (index, system) in self.systems.iter().enumerate() {
            let befores = system
                .before
                .iter()
                .map(|&other| Ok((index, find(other, system.name)?)));
            let afters = system
                .after
                .iter()
                .map(|&other| Ok((find(other, system.name)?, index)));
            for edge in befores.chain(afters) {
                let (first, second): (usize, usize) = edge?;
                let (Some(a), Some(b)) = (self.systems.get(first), self.systems.get(second)) else {
                    continue;
                };
                if first == second {
                    return Err(invalid(format!(
                        "system `{}` is ordered against itself",
                        a.name
                    )));
                }
                if a.stage > b.stage {
                    return Err(invalid(format!(
                        "`{}` must run before `{}`, but its stage runs later",
                        a.name, b.name
                    )));
                }
                if a.stage == b.stage && !edges.contains(&(first, second)) {
                    edges.push((first, second));
                }
            }
        }

        let mut order = Vec::with_capacity(self.stages.len());
        for stage in 0..self.stages.len() {
            let members: Vec<usize> = (0..self.systems.len())
                .filter(|&index| {
                    self.systems
                        .get(index)
                        .is_some_and(|system| system.stage == stage)
                })
                .collect();
            let mut placed: Vec<usize> = Vec::with_capacity(members.len());
            while placed.len() < members.len() {
                // Lowest insertion index whose predecessors are all placed.
                let next = members.iter().copied().find(|&candidate| {
                    !placed.contains(&candidate)
                        && edges
                            .iter()
                            .filter(|&&(_, second)| second == candidate)
                            .all(|&(first, _)| placed.contains(&first))
                });
                match next {
                    Some(index) => placed.push(index),
                    None => {
                        let stuck: Vec<&str> = members
                            .iter()
                            .filter(|index| !placed.contains(index))
                            .filter_map(|&index| self.systems.get(index).map(|system| system.name))
                            .collect();
                        return Err(invalid(format!("ordering cycle among {stuck:?}")));
                    }
                }
            }
            order.push(placed);
        }
        Ok(order)
    }
}

/// Whether a direct `before`/`after` constraint links `a` and `b`.
fn ordered(a: &SystemEntry, b: &SystemEntry) -> bool {
    a.before.contains(&b.name)
        || a.after.contains(&b.name)
        || b.before.contains(&a.name)
        || b.after.contains(&a.name)
}
