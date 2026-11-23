//! Type-erased component storage: archetype tables and sparse sets
//! (ADR-0011 §3, §4).
//!
//! Written in safe Rust: columns are `Vec<T>` behind `dyn AnyColumn` and are
//! recovered by `Any` downcasting once per archetype per query, never per
//! entity. Each column sits in a [`Locked`] (non-blocking `RwLock`), so
//! conflicting borrows are detected at run time and reported as
//! [`EcsErrorKind::BorrowConflict`] instead of aliasing, and the world is
//! `Send + Sync`.

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};

use crate::component::{ComponentId, Components, StorageType};
use crate::entity::Entity;
use crate::error::{EcsError, EcsErrorKind};

/// Change ticks of one stored component value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ComponentTicks {
    pub(crate) added: u64,
    pub(crate) changed: u64,
}

impl ComponentTicks {
    pub(crate) const fn new(tick: u64) -> Self {
        Self {
            added: tick,
            changed: tick,
        }
    }
}

/// Dense column of one component type inside an archetype table.
pub(crate) struct Column<T> {
    pub(crate) data: Vec<T>,
    pub(crate) ticks: Vec<ComponentTicks>,
}

impl<T> Column<T> {
    pub(crate) const fn new() -> Self {
        Self {
            data: Vec::new(),
            ticks: Vec::new(),
        }
    }

    pub(crate) fn push(&mut self, value: T, ticks: ComponentTicks) {
        self.data.push(value);
        self.ticks.push(ticks);
    }

    /// Writes `value` at `row` if it exists (replace) or at the end (push).
    /// Returns `false` if `row` is past the end.
    pub(crate) fn write(&mut self, row: usize, value: T, tick: u64) -> bool {
        if row == self.data.len() {
            self.push(value, ComponentTicks::new(tick));
            return true;
        }
        match (self.data.get_mut(row), self.ticks.get_mut(row)) {
            (Some(slot), Some(ticks)) => {
                *slot = value;
                ticks.changed = tick;
                true
            }
            _ => false,
        }
    }
}

/// Why a lock could not be taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LockFailure {
    /// Borrowed incompatibly right now.
    Busy,
    /// A panic happened while the storage was mutably borrowed.
    Poisoned,
}

impl LockFailure {
    #[track_caller]
    pub(crate) fn into_error<T>(self) -> EcsError {
        let kind = match self {
            Self::Busy => EcsErrorKind::BorrowConflict,
            Self::Poisoned => EcsErrorKind::Poisoned,
        };
        EcsError::new(kind).with_detail(format!("`{}`", std::any::type_name::<T>()))
    }
}

/// Storage behind a non-blocking reader-writer lock.
///
/// Only `try_read` / `try_write` are used: a borrow never waits, so a
/// conflict is reported at once (`ECS-0004`) instead of waiting, while
/// the world stays `Send + Sync`. Exclusive `&mut` access needs no lock.
pub(crate) struct Locked<S>(RwLock<S>);

impl<S> Locked<S> {
    pub(crate) const fn new(storage: S) -> Self {
        Self(RwLock::new(storage))
    }

    pub(crate) fn read(&self) -> Result<RwLockReadGuard<'_, S>, LockFailure> {
        match self.0.try_read() {
            Ok(guard) => Ok(guard),
            Err(TryLockError::WouldBlock) => Err(LockFailure::Busy),
            Err(TryLockError::Poisoned(_)) => Err(LockFailure::Poisoned),
        }
    }

    pub(crate) fn write(&self) -> Result<RwLockWriteGuard<'_, S>, LockFailure> {
        match self.0.try_write() {
            Ok(guard) => Ok(guard),
            Err(TryLockError::WouldBlock) => Err(LockFailure::Busy),
            Err(TryLockError::Poisoned(_)) => Err(LockFailure::Poisoned),
        }
    }

    pub(crate) fn is_poisoned(&self) -> bool {
        self.0.is_poisoned()
    }

    pub(crate) fn get_mut(&mut self) -> Result<&mut S, LockFailure> {
        self.0.get_mut().map_err(|_| LockFailure::Poisoned)
    }

    /// The storage, ignoring poisoning (no borrow can be live).
    pub(crate) fn into_inner(self) -> S {
        self.0
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Why a type-erased storage operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StorageFault {
    OutOfRange,
    TypeMismatch,
    Poisoned,
}

impl StorageFault {
    #[track_caller]
    pub(crate) fn into_error(self, operation: &str) -> EcsError {
        match self {
            Self::Poisoned => {
                EcsError::new(EcsErrorKind::Poisoned).with_detail(operation.to_owned())
            }
            Self::OutOfRange => EcsError::new(EcsErrorKind::Internal)
                .with_detail(format!("{operation}: row out of range")),
            Self::TypeMismatch => EcsError::new(EcsErrorKind::Internal)
                .with_detail(format!("{operation}: column type mismatch")),
        }
    }
}

impl From<LockFailure> for StorageFault {
    fn from(_: LockFailure) -> Self {
        // Exclusive access can only fail through poisoning.
        Self::Poisoned
    }
}

/// Type-erased operations on a locked [`Column`].
pub(crate) trait AnyColumn: Any + Send + Sync {
    /// Whether a panic poisoned the column during a mutable borrow.
    fn is_poisoned(&self) -> bool;
    /// Removes `row` by swapping in the last row; drops the value.
    fn swap_remove_drop(&mut self, row: usize) -> Result<(), StorageFault>;
    /// Moves `row` to the end of `dst` (same component type) by swap-remove.
    fn swap_remove_into(&mut self, row: usize, dst: &mut dyn AnyColumn)
    -> Result<(), StorageFault>;
}

impl<T: Send + Sync + 'static> AnyColumn for Locked<Column<T>> {
    fn is_poisoned(&self) -> bool {
        Locked::is_poisoned(self)
    }

    fn swap_remove_drop(&mut self, row: usize) -> Result<(), StorageFault> {
        let column = self.get_mut()?;
        if row >= column.data.len() || row >= column.ticks.len() {
            return Err(StorageFault::OutOfRange);
        }
        column.data.swap_remove(row);
        column.ticks.swap_remove(row);
        Ok(())
    }

    fn swap_remove_into(
        &mut self,
        row: usize,
        dst: &mut dyn AnyColumn,
    ) -> Result<(), StorageFault> {
        let dst = column_lock_mut::<T>(dst)
            .ok_or(StorageFault::TypeMismatch)?
            .get_mut()?;
        let column = self.get_mut()?;
        if row >= column.data.len() || row >= column.ticks.len() {
            return Err(StorageFault::OutOfRange);
        }
        let value = column.data.swap_remove(row);
        let ticks = column.ticks.swap_remove(row);
        dst.push(value, ticks);
        Ok(())
    }
}

pub(crate) fn column_lock<T: 'static>(column: &dyn AnyColumn) -> Option<&Locked<Column<T>>> {
    let column: &dyn Any = column;
    column.downcast_ref::<Locked<Column<T>>>()
}

pub(crate) fn column_lock_mut<T: 'static>(
    column: &mut dyn AnyColumn,
) -> Option<&mut Locked<Column<T>>> {
    let column: &mut dyn Any = column;
    column.downcast_mut::<Locked<Column<T>>>()
}

/// Index of an archetype in its world, in creation order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct ArchetypeId(pub(crate) u32);

impl ArchetypeId {
    pub(crate) const EMPTY: Self = Self(0);

    pub(crate) const fn index(self) -> usize {
        self.0 as usize
    }
}

/// A table holding every entity with exactly one set of table components.
///
/// Opaque outside `spawn-ecs`: it appears in the [`crate::QueryData`] and
/// [`crate::QueryFilter`] traits so queries can be composed, and exposes only
/// read-only inspection.
pub struct Archetype {
    /// Sorted table component ids.
    pub(crate) components: Vec<ComponentId>,
    /// One column per entry of `components`, same order.
    pub(crate) columns: Vec<Box<dyn AnyColumn>>,
    /// Entity stored in each row.
    pub(crate) entities: Vec<Entity>,
}

impl fmt::Debug for Archetype {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Archetype")
            .field("components", &self.components)
            .field("entities", &self.entities.len())
            .finish()
    }
}

impl Archetype {
    /// Number of entities (rows) in this table.
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// Whether this table holds no entity.
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Entities in row order.
    pub fn entities(&self) -> &[Entity] {
        &self.entities
    }

    pub(crate) fn contains(&self, id: ComponentId) -> bool {
        self.components.binary_search(&id).is_ok()
    }

    pub(crate) fn column(&self, id: ComponentId) -> Option<&dyn AnyColumn> {
        let index = self.components.binary_search(&id).ok()?;
        self.columns.get(index).map(Box::as_ref)
    }

    pub(crate) fn column_mut(&mut self, id: ComponentId) -> Option<&mut dyn AnyColumn> {
        let index = self.components.binary_search(&id).ok()?;
        self.columns.get_mut(index).map(Box::as_mut)
    }

    /// Removes `row` from the entity list by swap-remove. Returns the entity
    /// moved into `row`, if any.
    pub(crate) fn swap_remove_entity(&mut self, row: usize) -> Result<Option<Entity>, EcsError> {
        if row >= self.entities.len() {
            return Err(EcsError::new(EcsErrorKind::Internal).with_detail("row out of range"));
        }
        self.entities.swap_remove(row);
        Ok(self.entities.get(row).copied())
    }
}

/// Every archetype of a world, in creation order. Archetype 0 is the empty
/// archetype (no table components).
pub(crate) struct Archetypes {
    list: Vec<Archetype>,
    /// Lookup only; never iterated, so its order cannot affect results.
    by_components: HashMap<Vec<ComponentId>, ArchetypeId>,
}

impl Archetypes {
    pub(crate) fn new() -> Self {
        let mut by_components = HashMap::new();
        by_components.insert(Vec::new(), ArchetypeId::EMPTY);
        Self {
            list: vec![Archetype {
                components: Vec::new(),
                columns: Vec::new(),
                entities: Vec::new(),
            }],
            by_components,
        }
    }

    pub(crate) fn iter(&self) -> std::slice::Iter<'_, Archetype> {
        self.list.iter()
    }

    pub(crate) fn len(&self) -> usize {
        self.list.len()
    }

    pub(crate) fn get(&self, id: ArchetypeId) -> Option<&Archetype> {
        self.list.get(id.index())
    }

    pub(crate) fn get_mut(&mut self, id: ArchetypeId) -> Option<&mut Archetype> {
        self.list.get_mut(id.index())
    }

    #[track_caller]
    pub(crate) fn require_mut(&mut self, id: ArchetypeId) -> Result<&mut Archetype, EcsError> {
        self.get_mut(id)
            .ok_or_else(|| EcsError::new(EcsErrorKind::Internal).with_detail("unknown archetype"))
    }

    /// Two distinct archetypes, mutably.
    #[track_caller]
    pub(crate) fn pair_mut(
        &mut self,
        a: ArchetypeId,
        b: ArchetypeId,
    ) -> Result<(&mut Archetype, &mut Archetype), EcsError> {
        match self.list.get_disjoint_mut([a.index(), b.index()]) {
            Ok([first, second]) => Ok((first, second)),
            Err(_) => {
                Err(EcsError::new(EcsErrorKind::Internal).with_detail("invalid archetype pair"))
            }
        }
    }

    /// Finds or creates the archetype for the sorted, deduplicated table
    /// component set `components`.
    #[track_caller]
    pub(crate) fn get_or_create(
        &mut self,
        components: Vec<ComponentId>,
        registry: &Components,
    ) -> Result<ArchetypeId, EcsError> {
        if let Some(&id) = self.by_components.get(&components) {
            return Ok(id);
        }
        let mut columns = Vec::with_capacity(components.len());
        for &component in &components {
            let info = registry
                .info(component)
                .filter(|info| info.storage == StorageType::Table)
                .ok_or_else(|| {
                    EcsError::new(EcsErrorKind::Internal)
                        .with_detail("archetype built from an unknown or sparse component")
                })?;
            columns.push((info.new_column)());
        }
        let id = ArchetypeId(u32::try_from(self.list.len()).map_err(|_| {
            EcsError::new(EcsErrorKind::Internal).with_detail("archetype count exceeds u32")
        })?);
        self.list.push(Archetype {
            components: components.clone(),
            columns,
            entities: Vec::new(),
        });
        self.by_components.insert(components, id);
        Ok(id)
    }
}

const EMPTY_SLOT: u32 = u32::MAX;

/// Sparse-set storage of one component type, keyed by entity index.
pub(crate) struct SparseSet<T> {
    /// Entity index -> dense index (`EMPTY_SLOT` when absent).
    sparse: Vec<u32>,
    pub(crate) dense: Vec<T>,
    pub(crate) entities: Vec<Entity>,
    pub(crate) ticks: Vec<ComponentTicks>,
}

impl<T> SparseSet<T> {
    pub(crate) const fn new() -> Self {
        Self {
            sparse: Vec::new(),
            dense: Vec::new(),
            entities: Vec::new(),
            ticks: Vec::new(),
        }
    }

    pub(crate) fn dense_index(&self, entity: Entity) -> Option<usize> {
        let slot = *self.sparse.get(entity.index() as usize)?;
        if slot == EMPTY_SLOT {
            return None;
        }
        let slot = slot as usize;
        (self.entities.get(slot) == Some(&entity)).then_some(slot)
    }

    pub(crate) fn get(&self, entity: Entity) -> Option<&T> {
        self.dense.get(self.dense_index(entity)?)
    }

    pub(crate) fn ticks(&self, entity: Entity) -> Option<ComponentTicks> {
        self.ticks.get(self.dense_index(entity)?).copied()
    }

    /// Value and ticks of `entity`, mutably.
    pub(crate) fn get_mut(&mut self, entity: Entity) -> Option<(&mut T, &mut ComponentTicks)> {
        let slot = self.dense_index(entity)?;
        match (self.dense.get_mut(slot), self.ticks.get_mut(slot)) {
            (Some(value), Some(ticks)) => Some((value, ticks)),
            _ => None,
        }
    }

    /// Inserts or replaces the value of `entity`. Returns `false` only if the
    /// dense index space is exhausted.
    pub(crate) fn insert(&mut self, entity: Entity, value: T, tick: u64) -> bool {
        if let Some((slot, ticks)) = self.get_mut(entity) {
            *slot = value;
            ticks.changed = tick;
            return true;
        }
        let Ok(dense) = u32::try_from(self.dense.len()) else {
            return false;
        };
        if dense == EMPTY_SLOT {
            return false;
        }
        let index = entity.index() as usize;
        if self.sparse.len() <= index {
            self.sparse.resize(index + 1, EMPTY_SLOT);
        }
        if let Some(slot) = self.sparse.get_mut(index) {
            *slot = dense;
        }
        self.dense.push(value);
        self.entities.push(entity);
        self.ticks.push(ComponentTicks::new(tick));
        true
    }

    pub(crate) fn remove(&mut self, entity: Entity) -> Option<T> {
        let slot = self.dense_index(entity)?;
        if let Some(sparse) = self.sparse.get_mut(entity.index() as usize) {
            *sparse = EMPTY_SLOT;
        }
        let value = self.dense.swap_remove(slot);
        self.entities.swap_remove(slot);
        self.ticks.swap_remove(slot);
        if let Some(&moved) = self.entities.get(slot)
            && let Some(sparse) = self.sparse.get_mut(moved.index() as usize)
        {
            // `slot < dense.len() <= EMPTY_SLOT`, so it fits in `u32`.
            *sparse = u32::try_from(slot).unwrap_or(EMPTY_SLOT);
        }
        Some(value)
    }
}

/// Type-erased operations on a locked [`SparseSet`].
pub(crate) trait AnySparseSet: Any + Send + Sync {
    /// Whether a panic poisoned the set during a mutable borrow.
    fn is_poisoned(&self) -> bool;
    /// Removes `entity`'s value if present; returns whether it was present.
    fn remove_drop(&mut self, entity: Entity) -> Result<bool, StorageFault>;
}

impl<T: Send + Sync + 'static> AnySparseSet for Locked<SparseSet<T>> {
    fn is_poisoned(&self) -> bool {
        Locked::is_poisoned(self)
    }

    fn remove_drop(&mut self, entity: Entity) -> Result<bool, StorageFault> {
        Ok(self.get_mut()?.remove(entity).is_some())
    }
}

pub(crate) fn sparse_lock<T: 'static>(set: &dyn AnySparseSet) -> Option<&Locked<SparseSet<T>>> {
    let set: &dyn Any = set;
    set.downcast_ref::<Locked<SparseSet<T>>>()
}

pub(crate) fn sparse_lock_mut<T: 'static>(
    set: &mut dyn AnySparseSet,
) -> Option<&mut Locked<SparseSet<T>>> {
    let set: &mut dyn Any = set;
    set.downcast_mut::<Locked<SparseSet<T>>>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_set_insert_replace_remove_keeps_dense_mapping() {
        let mut set = SparseSet::<u32>::new();
        let a = Entity::new(5, 0);
        let b = Entity::new(1, 0);
        let c = Entity::new(9, 2);
        assert!(set.insert(a, 10, 1));
        assert!(set.insert(b, 20, 1));
        assert!(set.insert(c, 30, 1));
        assert!(set.insert(b, 21, 2));
        assert_eq!(set.get(b), Some(&21));
        assert_eq!(
            set.ticks(b),
            Some(ComponentTicks {
                added: 1,
                changed: 2
            })
        );

        assert_eq!(set.remove(a), Some(10));
        assert_eq!(set.get(a), None);
        assert_eq!(set.get(c), Some(&30));
        assert_eq!(set.get(b), Some(&21));
        // Same index, different generation: not found.
        assert_eq!(set.get(Entity::new(9, 1)), None);
        assert_eq!(set.remove(a), None);
    }

    #[test]
    fn column_move_between_tables_keeps_ticks() {
        let mut column = Column::<u8>::new();
        column.push(1, ComponentTicks::new(3));
        column.push(2, ComponentTicks::new(4));
        let mut from = Locked::new(column);
        let mut to: Box<dyn AnyColumn> = Box::new(Locked::new(Column::<u8>::new()));
        from.swap_remove_into(0, to.as_mut()).unwrap();
        assert_eq!(from.read().unwrap().data, vec![2]);
        let to = column_lock::<u8>(to.as_ref()).unwrap().read().unwrap();
        assert_eq!(to.data, vec![1]);
        assert_eq!(to.ticks, vec![ComponentTicks::new(3)]);
        assert_eq!(from.swap_remove_drop(5), Err(StorageFault::OutOfRange));

        let mut wrong: Box<dyn AnyColumn> = Box::new(Locked::new(Column::<u16>::new()));
        assert_eq!(
            from.swap_remove_into(0, wrong.as_mut()),
            Err(StorageFault::TypeMismatch)
        );
    }

    #[test]
    fn locked_borrows_never_block() {
        let lock = Locked::new(Column::<u8>::new());
        let reader = lock.read().unwrap();
        assert!(lock.read().is_ok());
        assert_eq!(lock.write().err(), Some(LockFailure::Busy));
        drop(reader);
        let writer = lock.write().unwrap();
        assert_eq!(lock.read().err(), Some(LockFailure::Busy));
        drop(writer);
    }
}
