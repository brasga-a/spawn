//! The world: entities, component storage and resources (ADR-0011).

use std::any::{Any, TypeId, type_name};
use std::collections::HashMap;
use std::fmt;
use std::panic::Location;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::borrow::{ComponentRef, Res, ResMut};
use crate::bundle::{Bundle, BundleRegistrar, BundleWriter};
use crate::component::{Component, ComponentId, Components, StorageType};
use crate::entity::{Entities, Entity, EntityLocation};
use crate::error::{EcsError, EcsErrorKind};
use crate::query::{Query, QueryData, QueryFilter};
use crate::storage::{
    AnySparseSet, Archetype, ArchetypeId, Archetypes, Column, Locked, SparseSet, column_lock,
    column_lock_mut, sparse_lock, sparse_lock_mut,
};

/// Singleton data stored in a [`World`] (time, input samples, settings).
///
/// Implement it explicitly for each resource type; systems declare resource
/// access just like component access (ADR-0011 §9).
pub trait Resource: Send + Sync + 'static {}

type SparseSlot = Option<Box<dyn AnySparseSet>>;
/// Holds a `Locked<R>` for the resource type `R` it is keyed by.
type ResourceCell = Box<dyn Any + Send + Sync>;

static NEXT_WORLD_ID: AtomicU64 = AtomicU64::new(1);

/// Entities, their components and the world's resources.
///
/// Structural changes (spawn, despawn, insert, remove) need `&mut World`.
/// Queries and resource borrows work through `&World`: every column, sparse
/// set and resource sits behind a non-blocking `RwLock`, taken once per
/// archetype per query, so overlapping conflicting borrows fail with
/// [`EcsErrorKind::BorrowConflict`] instead of aliasing or waiting. Systems
/// run with `&World` and defer structural changes to [`crate::Commands`].
///
/// `World` is `Send + Sync`: it can move to another thread, and `&World` can
/// be shared between threads. A panic while a value is mutably borrowed
/// poisons that storage; later borrows of it fail with
/// [`EcsErrorKind::Poisoned`].
///
/// Iteration order is deterministic: archetypes in creation order, rows in
/// insertion order (a despawn or move swaps the last row into the gap).
pub struct World {
    id: u64,
    pub(crate) entities: Entities,
    pub(crate) components: Components,
    pub(crate) archetypes: Archetypes,
    /// Indexed by [`ComponentId`]; `Some` only for sparse-set components.
    pub(crate) sparse_sets: Vec<SparseSlot>,
    /// Lookup only; never iterated.
    resources: HashMap<TypeId, ResourceCell>,
    change_tick: u64,
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for World {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("World")
            .field("id", &self.id)
            .field("entities", &self.entities.alive())
            .field("components", &self.components.len())
            .field("archetypes", &self.archetypes.len())
            .field("resources", &self.resources.len())
            .field("change_tick", &self.change_tick)
            .finish()
    }
}

impl World {
    /// Creates an empty world without an entity limit (beyond the 32-bit index
    /// space).
    pub fn new() -> Self {
        Self {
            id: NEXT_WORLD_ID.fetch_add(1, Ordering::Relaxed),
            entities: Entities::new(),
            components: Components::new(),
            archetypes: Archetypes::new(),
            sparse_sets: Vec::new(),
            resources: HashMap::new(),
            change_tick: 1,
        }
    }

    /// Process-unique identifier of this world.
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Number of live entities.
    pub const fn len(&self) -> usize {
        self.entities.alive()
    }

    /// Whether the world has no live entity.
    pub const fn is_empty(&self) -> bool {
        self.entities.alive() == 0
    }

    /// Maximum number of live (plus reserved) entities.
    pub const fn entity_limit(&self) -> usize {
        self.entities.limit()
    }

    /// Bounds the number of live (plus reserved) entities. Callers that spawn
    /// on behalf of untrusted sources (network, scripts) set it so memory
    /// growth stays bounded; spawning past it fails with
    /// [`EcsErrorKind::EntityLimit`]. Lowering it below the live count only
    /// blocks further spawns.
    pub fn set_entity_limit(&mut self, limit: usize) {
        self.entities.set_limit(limit);
    }

    /// Current change tick: the value stamped on component writes made now.
    pub const fn change_tick(&self) -> u64 {
        self.change_tick
    }

    /// Advances the change tick and returns the new value. The scheduler calls
    /// it before every system and at every sync point.
    pub fn increment_change_tick(&mut self) -> u64 {
        self.change_tick = self.change_tick.saturating_add(1);
        self.change_tick
    }

    /// Registers component type `T` (reading its [`Component::STORAGE`]) and
    /// returns its id. Spawning or inserting registers types automatically.
    pub fn register_component<T: Component>(&mut self) -> ComponentId {
        let (id, _) = self.components.register::<T>();
        self.ensure_sparse_sets();
        id
    }

    /// Id of component type `T`, if registered.
    pub fn component_id<T: Component>(&self) -> Option<ComponentId> {
        self.components.id_of::<T>()
    }

    /// Whether `entity` is alive in this world.
    pub fn is_alive(&self, entity: Entity) -> bool {
        self.entities.location(entity).is_some()
    }

    /// Spawns an entity with the components of `bundle`.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::EntityLimit`] if the entity limit is reached and
    /// [`EcsErrorKind::DuplicateComponent`] if `bundle` repeats a type.
    #[track_caller]
    pub fn spawn<B: Bundle>(&mut self, bundle: B) -> Result<Entity, EcsError> {
        self.flush_reserved()?;
        let ids = self.bundle_ids::<B>()?;
        let table = self.table_ids(&ids, &[]);
        let archetype_id = self.archetypes.get_or_create(table, &self.components)?;
        self.ensure_unpoisoned(&[archetype_id], Some(&ids))?;
        let archetype = self.archetypes.require_mut(archetype_id)?;
        let row = archetype.entities.len();
        let entity = self.entities.alloc(EntityLocation {
            archetype: archetype_id,
            row,
        })?;
        archetype.entities.push(entity);
        self.write_bundle(entity, archetype_id, row, bundle)?;
        Ok(entity)
    }

    /// Despawns `entity`, dropping all its components.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::StaleEntity`] if `entity` is not alive.
    #[track_caller]
    pub fn despawn(&mut self, entity: Entity) -> Result<(), EcsError> {
        self.flush_reserved()?;
        let location = self.entities.require(entity)?;
        self.ensure_unpoisoned(&[location.archetype], None)?;
        let archetype = self.archetypes.require_mut(location.archetype)?;
        for column in &mut archetype.columns {
            column
                .swap_remove_drop(location.row)
                .map_err(|fault| fault.into_error("despawn"))?;
        }
        if let Some(moved) = archetype.swap_remove_entity(location.row)? {
            self.entities.set_location(moved, location);
        }
        for set in self.sparse_sets.iter_mut().flatten() {
            set.remove_drop(entity)
                .map_err(|fault| fault.into_error("despawn"))?;
        }
        self.entities.free(entity);
        Ok(())
    }

    /// Adds the components of `bundle` to `entity`, replacing values of types
    /// it already has.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::StaleEntity`] if `entity` is not alive and
    /// [`EcsErrorKind::DuplicateComponent`] if `bundle` repeats a type.
    #[track_caller]
    pub fn insert<B: Bundle>(&mut self, entity: Entity, bundle: B) -> Result<(), EcsError> {
        self.flush_reserved()?;
        let location = self.entities.require(entity)?;
        let ids = self.bundle_ids::<B>()?;
        let current = self.archetype_components(location.archetype)?;
        let target = self.table_ids(&ids, &current);
        let target_id = self.archetypes.get_or_create(target, &self.components)?;
        self.ensure_unpoisoned(&[location.archetype, target_id], Some(&ids))?;
        let row = if target_id == location.archetype {
            location.row
        } else {
            self.move_entity(entity, location, target_id)?
        };
        let archetype = self.entities.require(entity)?.archetype;
        self.write_bundle(entity, archetype, row, bundle)
    }

    /// Removes the components of bundle `B` from `entity`, dropping them.
    /// Types the entity does not have are ignored.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::StaleEntity`] if `entity` is not alive.
    #[track_caller]
    pub fn remove<B: Bundle>(&mut self, entity: Entity) -> Result<(), EcsError> {
        self.flush_reserved()?;
        let location = self.entities.require(entity)?;
        let ids = self.bundle_ids::<B>()?;
        let current = self.archetype_components(location.archetype)?;
        let target: Vec<ComponentId> = current
            .iter()
            .copied()
            .filter(|id| !ids.contains(id))
            .collect();
        let target_id = self.archetypes.get_or_create(target, &self.components)?;
        self.ensure_unpoisoned(&[location.archetype, target_id], Some(&ids))?;
        if target_id != location.archetype {
            self.move_entity(entity, location, target_id)?;
        }
        for id in ids {
            if let Some(Some(set)) = self.sparse_sets.get_mut(id.index()) {
                set.remove_drop(entity)
                    .map_err(|fault| fault.into_error("remove"))?;
            }
        }
        Ok(())
    }

    /// Borrows component `T` of `entity`.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::StaleEntity`], [`EcsErrorKind::MissingComponent`], or
    /// [`EcsErrorKind::BorrowConflict`] if `T` is mutably borrowed by a live
    /// query.
    #[track_caller]
    pub fn get<T: Component>(&self, entity: Entity) -> Result<ComponentRef<'_, T>, EcsError> {
        let caller = Location::caller();
        self.get_at::<T>(entity).map_err(|error| error.at(caller))
    }

    fn get_at<T: Component>(&self, entity: Entity) -> Result<ComponentRef<'_, T>, EcsError> {
        let location = self.entities.require(entity)?;
        let missing = || missing_component::<T>(entity);
        let id = self.components.id_of::<T>().ok_or_else(missing)?;
        match T::STORAGE {
            StorageType::Table => {
                let archetype = self
                    .archetypes
                    .get(location.archetype)
                    .ok_or_else(missing)?;
                if !archetype.contains(id) {
                    return Err(missing());
                }
                let column = table_lock::<T>(archetype, id)?
                    .read()
                    .map_err(|failure| failure.into_error::<T>())?;
                ComponentRef::table(column, location.row)
                    .ok_or_else(|| internal::<T>("table row out of range"))
            }
            StorageType::SparseSet => {
                let set = self
                    .sparse_lock::<T>(id)?
                    .read()
                    .map_err(|failure| failure.into_error::<T>())?;
                let dense = set.dense_index(entity).ok_or_else(missing)?;
                ComponentRef::sparse(set, dense).ok_or_else(missing)
            }
        }
    }

    /// Mutably borrows component `T` of `entity`, marking it changed.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::StaleEntity`] or [`EcsErrorKind::MissingComponent`].
    #[track_caller]
    pub fn get_mut<T: Component>(&mut self, entity: Entity) -> Result<&mut T, EcsError> {
        let caller = Location::caller();
        self.get_mut_at::<T>(entity)
            .map_err(|error| error.at(caller))
    }

    fn get_mut_at<T: Component>(&mut self, entity: Entity) -> Result<&mut T, EcsError> {
        let location = self.entities.require(entity)?;
        let missing = || missing_component::<T>(entity);
        let id = self.components.id_of::<T>().ok_or_else(missing)?;
        let tick = self.change_tick;
        let (value, ticks) = match T::STORAGE {
            StorageType::Table => {
                let column = self
                    .archetypes
                    .get_mut(location.archetype)
                    .and_then(|archetype| archetype.column_mut(id))
                    .ok_or_else(missing)?;
                let column = column_lock_mut::<T>(column)
                    .ok_or_else(|| internal::<T>("table column mismatch"))?
                    .get_mut()
                    .map_err(|failure| failure.into_error::<T>())?;
                match (
                    column.data.get_mut(location.row),
                    column.ticks.get_mut(location.row),
                ) {
                    (Some(value), Some(ticks)) => (value, ticks),
                    _ => return Err(internal::<T>("table row out of range")),
                }
            }
            StorageType::SparseSet => self
                .sparse_sets
                .get_mut(id.index())
                .and_then(Option::as_mut)
                .and_then(|set| sparse_lock_mut::<T>(set.as_mut()))
                .ok_or_else(|| internal::<T>("missing sparse set"))?
                .get_mut()
                .map_err(|failure| failure.into_error::<T>())?
                .get_mut(entity)
                .ok_or_else(missing)?,
        };
        ticks.changed = tick;
        Ok(value)
    }

    /// Whether `entity` is alive and has component `T`.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::BorrowConflict`] if `T` is a sparse-set component
    /// mutably borrowed by a live query.
    #[track_caller]
    pub fn contains<T: Component>(&self, entity: Entity) -> Result<bool, EcsError> {
        let caller = Location::caller();
        self.contains_at::<T>(entity)
            .map_err(|error| error.at(caller))
    }

    fn contains_at<T: Component>(&self, entity: Entity) -> Result<bool, EcsError> {
        let Some(location) = self.entities.location(entity) else {
            return Ok(false);
        };
        let Some(id) = self.components.id_of::<T>() else {
            return Ok(false);
        };
        match T::STORAGE {
            StorageType::Table => Ok(self
                .archetypes
                .get(location.archetype)
                .is_some_and(|archetype| archetype.contains(id))),
            StorageType::SparseSet => {
                let set = self
                    .sparse_lock::<T>(id)?
                    .read()
                    .map_err(|failure| failure.into_error::<T>())?;
                Ok(set.dense_index(entity).is_some())
            }
        }
    }

    /// Creates a query over `Q` with no filter. Change filters compare against
    /// tick `0` (everything counts as changed) unless [`Query::since`] is used.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::QueryAliasing`] if `Q` accesses a component mutably more
    /// than once.
    #[track_caller]
    pub fn query<Q: QueryData>(&self) -> Result<Query<'_, Q>, EcsError> {
        Query::new(self, 0)
    }

    /// Creates a query over `Q` filtered by `F`; see [`World::query`].
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::QueryAliasing`] as for [`World::query`].
    #[track_caller]
    pub fn query_filtered<Q: QueryData, F: QueryFilter>(
        &self,
    ) -> Result<Query<'_, Q, F>, EcsError> {
        Query::new(self, 0)
    }

    /// Stores `resource`, returning the previous value of the same type.
    pub fn insert_resource<R: Resource>(&mut self, resource: R) -> Option<R> {
        let previous = self
            .resources
            .insert(TypeId::of::<R>(), Box::new(Locked::new(resource)));
        previous.and_then(take_resource::<R>)
    }

    /// Removes and returns resource `R`. A value poisoned by a panic is
    /// returned too: the caller owns it now.
    pub fn remove_resource<R: Resource>(&mut self) -> Option<R> {
        self.resources
            .remove(&TypeId::of::<R>())
            .and_then(take_resource::<R>)
    }

    /// Whether resource `R` is stored.
    pub fn contains_resource<R: Resource>(&self) -> bool {
        self.resources.contains_key(&TypeId::of::<R>())
    }

    /// Borrows resource `R`.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::MissingResource`], [`EcsErrorKind::BorrowConflict`] or
    /// [`EcsErrorKind::Poisoned`].
    #[track_caller]
    pub fn resource<R: Resource>(&self) -> Result<Res<'_, R>, EcsError> {
        let caller = Location::caller();
        self.resource_at::<R>().map_err(|error| error.at(caller))
    }

    fn resource_at<R: Resource>(&self) -> Result<Res<'_, R>, EcsError> {
        self.resource_lock::<R>()?
            .read()
            .map(Res)
            .map_err(|failure| failure.into_error::<R>())
    }

    /// Mutably borrows resource `R`.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::MissingResource`], [`EcsErrorKind::BorrowConflict`] or
    /// [`EcsErrorKind::Poisoned`].
    #[track_caller]
    pub fn resource_mut<R: Resource>(&self) -> Result<ResMut<'_, R>, EcsError> {
        let caller = Location::caller();
        self.resource_mut_at::<R>()
            .map_err(|error| error.at(caller))
    }

    fn resource_mut_at<R: Resource>(&self) -> Result<ResMut<'_, R>, EcsError> {
        self.resource_lock::<R>()?
            .write()
            .map(ResMut)
            .map_err(|failure| failure.into_error::<R>())
    }

    #[track_caller]
    fn resource_lock<R: Resource>(&self) -> Result<&Locked<R>, EcsError> {
        let Some(cell) = self.resources.get(&TypeId::of::<R>()) else {
            return Err(EcsError::new(EcsErrorKind::MissingResource).with_detail(type_name::<R>()));
        };
        let cell: &dyn Any = cell.as_ref();
        cell.downcast_ref::<Locked<R>>()
            .ok_or_else(|| internal::<R>("resource type mismatch"))
    }

    /// Typed sparse set of component `T` (registered with id `id`).
    #[track_caller]
    pub(crate) fn sparse_lock<T: Component>(
        &self,
        id: ComponentId,
    ) -> Result<&Locked<SparseSet<T>>, EcsError> {
        let Some(set) = self.sparse_sets.get(id.index()).and_then(Option::as_ref) else {
            return Err(internal::<T>("missing sparse set"));
        };
        sparse_lock::<T>(set.as_ref()).ok_or_else(|| internal::<T>("sparse set mismatch"))
    }

    /// Fails with [`EcsErrorKind::Poisoned`] if a column of `archetypes`, or a
    /// sparse set among `sparse` (`None`: every sparse set), was poisoned by
    /// a panic. Structural changes check first, so they never stop half-way
    /// and leave columns of different lengths.
    #[track_caller]
    fn ensure_unpoisoned(
        &self,
        archetypes: &[ArchetypeId],
        sparse: Option<&[ComponentId]>,
    ) -> Result<(), EcsError> {
        let poisoned = |id: ComponentId| {
            let name = self.components.info(id).map_or("?", |info| info.name);
            EcsError::new(EcsErrorKind::Poisoned).with_detail(format!("`{name}`"))
        };
        for &archetype in archetypes {
            let Some(archetype) = self.archetypes.get(archetype) else {
                continue;
            };
            for (&id, column) in archetype.components.iter().zip(&archetype.columns) {
                if column.is_poisoned() {
                    return Err(poisoned(id));
                }
            }
        }
        for (index, set) in self.sparse_sets.iter().enumerate() {
            let id = ComponentId::from_index(index);
            let in_scope = sparse.is_none_or(|ids| ids.contains(&id));
            if in_scope && set.as_ref().is_some_and(|set| set.is_poisoned()) {
                return Err(poisoned(id));
            }
        }
        Ok(())
    }

    /// Makes every entity reserved through `&World` (command buffers) live,
    /// with no components.
    #[track_caller]
    pub(crate) fn flush_reserved(&mut self) -> Result<(), EcsError> {
        if self.entities.reserved_count() == 0 {
            return Ok(());
        }
        let empty = self.archetypes.require_mut(ArchetypeId::EMPTY)?;
        self.entities.take_reserved(|entity| {
            let row = empty.entities.len();
            empty.entities.push(entity);
            EntityLocation {
                archetype: ArchetypeId::EMPTY,
                row,
            }
        });
        Ok(())
    }

    /// Registers `B`'s types and returns their ids in declaration order.
    #[track_caller]
    fn bundle_ids<B: Bundle>(&mut self) -> Result<Vec<ComponentId>, EcsError> {
        let mut ids = Vec::new();
        B::register(&mut BundleRegistrar {
            components: &mut self.components,
            ids: &mut ids,
        });
        self.ensure_sparse_sets();
        for (index, id) in ids.iter().enumerate() {
            if ids.iter().take(index).any(|earlier| earlier == id) {
                let name = self.components.info(*id).map_or("?", |info| info.name);
                return Err(EcsError::new(EcsErrorKind::DuplicateComponent).with_detail(name));
            }
        }
        Ok(ids)
    }

    fn ensure_sparse_sets(&mut self) {
        let count = self.components.len();
        if self.sparse_sets.len() >= count {
            return;
        }
        self.sparse_sets.resize_with(count, || None);
        for (index, slot) in self.sparse_sets.iter_mut().enumerate() {
            if slot.is_some() {
                continue;
            }
            let id = ComponentId::from_index(index);
            if let Some(info) = self.components.info(id)
                && info.storage == StorageType::SparseSet
            {
                *slot = Some((info.new_sparse_set)());
            }
        }
    }

    /// Sorted union of `current` and the table components among `ids`.
    fn table_ids(&self, ids: &[ComponentId], current: &[ComponentId]) -> Vec<ComponentId> {
        let mut table = current.to_vec();
        for &id in ids {
            let is_table = self
                .components
                .info(id)
                .is_some_and(|info| info.storage == StorageType::Table);
            if is_table && !table.contains(&id) {
                table.push(id);
            }
        }
        table.sort_unstable();
        table
    }

    #[track_caller]
    fn archetype_components(&self, archetype: ArchetypeId) -> Result<Vec<ComponentId>, EcsError> {
        self.archetypes
            .get(archetype)
            .map(|archetype| archetype.components.clone())
            .ok_or_else(|| EcsError::new(EcsErrorKind::Internal).with_detail("unknown archetype"))
    }

    /// Moves `entity` from its archetype to `target`, carrying shared columns
    /// and dropping the rest. Returns the new row.
    #[track_caller]
    fn move_entity(
        &mut self,
        entity: Entity,
        from: EntityLocation,
        target: ArchetypeId,
    ) -> Result<usize, EcsError> {
        let (source, destination) = self.archetypes.pair_mut(from.archetype, target)?;
        for (id, column) in source.components.iter().zip(source.columns.iter_mut()) {
            match destination.column_mut(*id) {
                Some(destination_column) => column.swap_remove_into(from.row, destination_column),
                None => column.swap_remove_drop(from.row),
            }
            .map_err(|fault| fault.into_error("move between archetypes"))?;
        }
        let swapped = source.swap_remove_entity(from.row)?;
        let row = destination.entities.len();
        destination.entities.push(entity);
        self.entities.set_location(
            entity,
            EntityLocation {
                archetype: target,
                row,
            },
        );
        if let Some(swapped) = swapped {
            self.entities.set_location(swapped, from);
        }
        Ok(row)
    }

    #[track_caller]
    fn write_bundle<B: Bundle>(
        &mut self,
        entity: Entity,
        archetype: ArchetypeId,
        row: usize,
        bundle: B,
    ) -> Result<(), EcsError> {
        let tick = self.change_tick;
        let archetype = self.archetypes.require_mut(archetype)?;
        bundle.write(&mut BundleWriter {
            components: &self.components,
            archetype,
            row,
            sparse_sets: &mut self.sparse_sets,
            entity,
            tick,
        })
    }

    #[cfg(test)]
    pub(crate) fn entities_mut(&mut self) -> &mut Entities {
        &mut self.entities
    }
}

#[track_caller]
pub(crate) fn missing_component<T>(entity: Entity) -> EcsError {
    EcsError::new(EcsErrorKind::MissingComponent)
        .with_detail(format!("{entity} has no `{}`", type_name::<T>()))
}

/// Typed column of table component `T` (registered with id `id`) in
/// `archetype`.
#[track_caller]
pub(crate) fn table_lock<T: Component>(
    archetype: &Archetype,
    id: ComponentId,
) -> Result<&Locked<Column<T>>, EcsError> {
    let Some(column) = archetype.column(id) else {
        return Err(internal::<T>("missing table column"));
    };
    column_lock::<T>(column).ok_or_else(|| internal::<T>("table column mismatch"))
}

/// Unwraps a resource cell taken out of the map. Poisoning is ignored: the
/// value is owned again and no borrow of it is live.
fn take_resource<R: Resource>(cell: ResourceCell) -> Option<R> {
    let lock = cell.downcast::<Locked<R>>().ok()?;
    Some(lock.into_inner())
}

#[track_caller]
pub(crate) fn internal<T>(detail: &str) -> EcsError {
    EcsError::new(EcsErrorKind::Internal).with_detail(format!("{detail} (`{}`)", type_name::<T>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Marker;
    impl Component for Marker {}

    #[test]
    fn exhausted_generation_retires_the_slot() {
        let mut world = World::new();
        let first = world.spawn(Marker).unwrap();
        world
            .entities_mut()
            .force_generation(first.index(), u32::MAX - 1);
        let last = Entity::new(first.index(), u32::MAX - 1);
        assert!(world.is_alive(last));
        world.despawn(last).unwrap();
        // The slot is never handed out again: no later entity can alias `last`.
        let next = world.spawn(Marker).unwrap();
        assert_ne!(next.index(), first.index());
        assert!(!world.is_alive(Entity::new(first.index(), u32::MAX)));
    }
}
