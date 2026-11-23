//! Typed queries, filters and change detection (ADR-0011 §4, §8).
//!
//! A query is a [`QueryData`] type (`&T`, `&mut T`, [`Entity`] or a tuple of
//! them) plus an optional [`QueryFilter`] ([`With`], [`Without`],
//! [`Changed`], [`Added`] or a tuple of them). Aliasing inside one query
//! (`(&mut A, &A)`) is rejected when the query is created; conflicting borrows
//! between two live queries are detected per column and reported as
//! [`EcsErrorKind::BorrowConflict`].
//!
//! Items are handed to a closure ([`Query::for_each`]) and live only for
//! that call, which keeps the implementation free of `unsafe`.

use std::cell::{Ref, RefMut};
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::panic::Location;

use crate::access::{AccessKey, AccessMode};
use crate::component::{Component, StorageType};
use crate::entity::Entity;
use crate::error::{EcsError, EcsErrorKind};
use crate::storage::{
    Archetype, Column, SparseSet, downcast_column, downcast_column_mut, downcast_sparse,
    downcast_sparse_mut,
};
use crate::world::{World, borrow_conflict, internal};

/// Data fetched by a query. Implemented for `&T`, `&mut T` (yielding
/// [`Mut<T>`]), [`Entity`] and tuples of up to twelve of them.
pub trait QueryData {
    /// Per-archetype borrow held while iterating.
    type Fetch<'w>;
    /// Item handed to the closure for one entity.
    type Item<'f>;

    /// Reports every component this data reads or writes.
    fn visit_access(visit: &mut dyn FnMut(AccessKey, AccessMode));

    /// Whether entities of `archetype` can match (table components present).
    fn matches(world: &World, archetype: &Archetype) -> bool;

    /// Borrows the storage this data needs for `archetype`.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::BorrowConflict`] if the storage is already borrowed
    /// incompatibly.
    fn fetch<'w>(world: &'w World, archetype: &'w Archetype) -> Result<Self::Fetch<'w>, EcsError>;

    /// Item of `entity` at `row`, or `None` if it lacks a sparse-set component.
    fn get<'f>(
        fetch: &'f mut Self::Fetch<'_>,
        row: usize,
        entity: Entity,
    ) -> Option<Self::Item<'f>>;
}

/// Row filter of a query. Implemented for `()`, [`With`], [`Without`],
/// [`Changed`], [`Added`] and tuples of up to twelve filters (all must pass).
pub trait QueryFilter {
    /// Whether [`QueryFilter::filter_rows`] must run (otherwise
    /// [`QueryFilter::matches`] decides per archetype).
    const ROW_LEVEL: bool;

    /// Reports every component this filter reads.
    fn visit_access(visit: &mut dyn FnMut(AccessKey, AccessMode));

    /// Whether entities of `archetype` can pass.
    fn matches(world: &World, archetype: &Archetype) -> bool;

    /// Clears `mask[i]` for row `first_row + i` of `archetype` if that row
    /// fails the filter. `since` is the change-detection baseline.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::BorrowConflict`] if the storage is mutably borrowed.
    fn filter_rows(
        world: &World,
        archetype: &Archetype,
        since: u64,
        first_row: usize,
        mask: &mut [bool],
    ) -> Result<(), EcsError>;
}

/// Mutable component reference that marks the component changed when it is
/// mutably dereferenced.
pub struct Mut<'a, T> {
    value: &'a mut T,
    changed: &'a mut u64,
    tick: u64,
}

impl<T> Mut<'_, T> {
    /// Mutable access without marking the component changed. For writes that
    /// must stay invisible to change detection (for example caches).
    pub fn bypass_change_detection(&mut self) -> &mut T {
        self.value
    }
}

impl<T> Deref for Mut<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.value
    }
}

impl<T> DerefMut for Mut<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        *self.changed = self.tick;
        self.value
    }
}

/// Fetch of `&T`.
pub struct ReadFetch<'w, T>(ReadInner<'w, T>);

enum ReadInner<'w, T> {
    Table(Ref<'w, Column<T>>),
    Sparse(Ref<'w, SparseSet<T>>),
}

/// Fetch of `&mut T`.
pub struct WriteFetch<'w, T> {
    inner: WriteInner<'w, T>,
    tick: u64,
}

enum WriteInner<'w, T> {
    Table(RefMut<'w, Column<T>>),
    Sparse(RefMut<'w, SparseSet<T>>),
}

fn table_matches<T: Component>(world: &World, archetype: &Archetype) -> bool {
    match T::STORAGE {
        StorageType::Table => world
            .component_id::<T>()
            .is_some_and(|id| archetype.contains(id)),
        // Checked per row; an unregistered type is on no entity.
        StorageType::SparseSet => world.component_id::<T>().is_some(),
    }
}

impl<T: Component> QueryData for &T {
    type Fetch<'w> = ReadFetch<'w, T>;
    type Item<'f> = &'f T;

    fn visit_access(visit: &mut dyn FnMut(AccessKey, AccessMode)) {
        visit(AccessKey::component::<T>(), AccessMode::Read);
    }

    fn matches(world: &World, archetype: &Archetype) -> bool {
        table_matches::<T>(world, archetype)
    }

    fn fetch<'w>(world: &'w World, archetype: &'w Archetype) -> Result<ReadFetch<'w, T>, EcsError> {
        let id = world
            .component_id::<T>()
            .ok_or_else(|| internal::<T>("query fetch of unregistered component"))?;
        match T::STORAGE {
            StorageType::Table => {
                let cell = archetype
                    .column(id)
                    .ok_or_else(|| internal::<T>("query fetch of missing column"))?;
                let guard = cell.try_borrow().map_err(|_| borrow_conflict::<T>())?;
                let guard = Ref::filter_map(guard, |column| downcast_column::<T>(column.as_ref()))
                    .map_err(|_| internal::<T>("table column mismatch"))?;
                Ok(ReadFetch(ReadInner::Table(guard)))
            }
            StorageType::SparseSet => {
                let guard = world
                    .sparse_set(id)?
                    .try_borrow()
                    .map_err(|_| borrow_conflict::<T>())?;
                let guard = Ref::filter_map(guard, |set| downcast_sparse::<T>(set.as_ref()))
                    .map_err(|_| internal::<T>("sparse set mismatch"))?;
                Ok(ReadFetch(ReadInner::Sparse(guard)))
            }
        }
    }

    fn get<'f>(fetch: &'f mut ReadFetch<'_, T>, row: usize, entity: Entity) -> Option<&'f T> {
        match &fetch.0 {
            ReadInner::Table(column) => column.data.get(row),
            ReadInner::Sparse(set) => set.get(entity),
        }
    }
}

impl<T: Component> QueryData for &mut T {
    type Fetch<'w> = WriteFetch<'w, T>;
    type Item<'f> = Mut<'f, T>;

    fn visit_access(visit: &mut dyn FnMut(AccessKey, AccessMode)) {
        visit(AccessKey::component::<T>(), AccessMode::Write);
    }

    fn matches(world: &World, archetype: &Archetype) -> bool {
        table_matches::<T>(world, archetype)
    }

    fn fetch<'w>(
        world: &'w World,
        archetype: &'w Archetype,
    ) -> Result<WriteFetch<'w, T>, EcsError> {
        let id = world
            .component_id::<T>()
            .ok_or_else(|| internal::<T>("query fetch of unregistered component"))?;
        let inner = match T::STORAGE {
            StorageType::Table => {
                let cell = archetype
                    .column(id)
                    .ok_or_else(|| internal::<T>("query fetch of missing column"))?;
                let guard = cell.try_borrow_mut().map_err(|_| borrow_conflict::<T>())?;
                let guard =
                    RefMut::filter_map(guard, |column| downcast_column_mut::<T>(column.as_mut()))
                        .map_err(|_| internal::<T>("table column mismatch"))?;
                WriteInner::Table(guard)
            }
            StorageType::SparseSet => {
                let guard = world
                    .sparse_set(id)?
                    .try_borrow_mut()
                    .map_err(|_| borrow_conflict::<T>())?;
                let guard = RefMut::filter_map(guard, |set| downcast_sparse_mut::<T>(set.as_mut()))
                    .map_err(|_| internal::<T>("sparse set mismatch"))?;
                WriteInner::Sparse(guard)
            }
        };
        Ok(WriteFetch {
            inner,
            tick: world.change_tick(),
        })
    }

    fn get<'f>(fetch: &'f mut WriteFetch<'_, T>, row: usize, entity: Entity) -> Option<Mut<'f, T>> {
        let tick = fetch.tick;
        let (value, ticks) = match &mut fetch.inner {
            WriteInner::Table(column) => {
                let Column { data, ticks } = &mut **column;
                (data.get_mut(row)?, ticks.get_mut(row)?)
            }
            WriteInner::Sparse(set) => set.get_mut(entity)?,
        };
        Some(Mut {
            value,
            changed: &mut ticks.changed,
            tick,
        })
    }
}

impl QueryData for Entity {
    type Fetch<'w> = ();
    type Item<'f> = Entity;

    fn visit_access(_visit: &mut dyn FnMut(AccessKey, AccessMode)) {}

    fn matches(_world: &World, _archetype: &Archetype) -> bool {
        true
    }

    fn fetch<'w>(_world: &'w World, _archetype: &'w Archetype) -> Result<(), EcsError> {
        Ok(())
    }

    fn get(_fetch: &mut (), _row: usize, entity: Entity) -> Option<Entity> {
        Some(entity)
    }
}

macro_rules! impl_query_data_tuple {
    ($($name:ident),+) => {
        impl<$($name: QueryData),+> QueryData for ($($name,)+) {
            type Fetch<'w> = ($($name::Fetch<'w>,)+);
            type Item<'f> = ($($name::Item<'f>,)+);

            fn visit_access(visit: &mut dyn FnMut(AccessKey, AccessMode)) {
                $($name::visit_access(visit);)+
            }

            fn matches(world: &World, archetype: &Archetype) -> bool {
                $($name::matches(world, archetype))&&+
            }

            fn fetch<'w>(world: &'w World, archetype: &'w Archetype) -> Result<Self::Fetch<'w>, EcsError> {
                Ok(($($name::fetch(world, archetype)?,)+))
            }

            #[allow(non_snake_case)]
            fn get<'f>(fetch: &'f mut Self::Fetch<'_>, row: usize, entity: Entity) -> Option<Self::Item<'f>> {
                let ($($name,)+) = fetch;
                Some(($($name::get($name, row, entity)?,)+))
            }
        }
    };
}

impl_query_data_tuple!(Q0);
impl_query_data_tuple!(Q0, Q1);
impl_query_data_tuple!(Q0, Q1, Q2);
impl_query_data_tuple!(Q0, Q1, Q2, Q3);
impl_query_data_tuple!(Q0, Q1, Q2, Q3, Q4);
impl_query_data_tuple!(Q0, Q1, Q2, Q3, Q4, Q5);
impl_query_data_tuple!(Q0, Q1, Q2, Q3, Q4, Q5, Q6);
impl_query_data_tuple!(Q0, Q1, Q2, Q3, Q4, Q5, Q6, Q7);
impl_query_data_tuple!(Q0, Q1, Q2, Q3, Q4, Q5, Q6, Q7, Q8);
impl_query_data_tuple!(Q0, Q1, Q2, Q3, Q4, Q5, Q6, Q7, Q8, Q9);
impl_query_data_tuple!(Q0, Q1, Q2, Q3, Q4, Q5, Q6, Q7, Q8, Q9, Q10);
impl_query_data_tuple!(Q0, Q1, Q2, Q3, Q4, Q5, Q6, Q7, Q8, Q9, Q10, Q11);

/// Filter: entities that have component `T` (not fetched).
pub struct With<T>(PhantomData<fn() -> T>);

/// Filter: entities that do not have component `T`.
pub struct Without<T>(PhantomData<fn() -> T>);

/// Filter: entities whose `T` was added or mutably accessed after the
/// baseline tick (for systems, their previous run).
pub struct Changed<T>(PhantomData<fn() -> T>);

/// Filter: entities whose `T` was added after the baseline tick.
pub struct Added<T>(PhantomData<fn() -> T>);

const fn is_sparse<T: Component>() -> bool {
    matches!(T::STORAGE, StorageType::SparseSet)
}

/// Clears mask entries of rows whose sparse-set membership of `T` differs
/// from `keep_if_present`.
fn filter_sparse_presence<T: Component>(
    world: &World,
    archetype: &Archetype,
    first_row: usize,
    mask: &mut [bool],
    keep_if_present: bool,
) -> Result<(), EcsError> {
    let Some(id) = world.component_id::<T>() else {
        if keep_if_present {
            mask.fill(false);
        }
        return Ok(());
    };
    let set = world
        .sparse_set(id)?
        .try_borrow()
        .map_err(|_| borrow_conflict::<T>())?;
    let entities = archetype.entities().iter().skip(first_row);
    for (keep, &entity) in mask.iter_mut().zip(entities) {
        if set.contains(entity) != keep_if_present {
            *keep = false;
        }
    }
    Ok(())
}

/// Clears mask entries of rows whose `T` ticks fail `pass`.
fn filter_ticks<T: Component>(
    world: &World,
    archetype: &Archetype,
    first_row: usize,
    mask: &mut [bool],
    pass: impl Fn(u64, u64) -> bool,
) -> Result<(), EcsError> {
    let Some(id) = world.component_id::<T>() else {
        mask.fill(false);
        return Ok(());
    };
    match T::STORAGE {
        StorageType::Table => {
            let Some(cell) = archetype.column(id) else {
                mask.fill(false);
                return Ok(());
            };
            let column = cell.try_borrow().map_err(|_| borrow_conflict::<T>())?;
            let column = downcast_column::<T>(column.as_ref())
                .ok_or_else(|| internal::<T>("table column mismatch"))?;
            let ticks = column.ticks.iter().skip(first_row);
            for (keep, ticks) in mask.iter_mut().zip(ticks) {
                if !pass(ticks.added, ticks.changed) {
                    *keep = false;
                }
            }
        }
        StorageType::SparseSet => {
            let set = world
                .sparse_set(id)?
                .try_borrow()
                .map_err(|_| borrow_conflict::<T>())?;
            let set = downcast_sparse::<T>(set.as_ref())
                .ok_or_else(|| internal::<T>("sparse set mismatch"))?;
            let entities = archetype.entities().iter().skip(first_row);
            for (keep, &entity) in mask.iter_mut().zip(entities) {
                let passes = set
                    .ticks(entity)
                    .is_some_and(|ticks| pass(ticks.added, ticks.changed));
                if !passes {
                    *keep = false;
                }
            }
        }
    }
    Ok(())
}

impl QueryFilter for () {
    const ROW_LEVEL: bool = false;

    fn visit_access(_visit: &mut dyn FnMut(AccessKey, AccessMode)) {}

    fn matches(_world: &World, _archetype: &Archetype) -> bool {
        true
    }

    fn filter_rows(
        _world: &World,
        _archetype: &Archetype,
        _since: u64,
        _first_row: usize,
        _mask: &mut [bool],
    ) -> Result<(), EcsError> {
        Ok(())
    }
}

impl<T: Component> QueryFilter for With<T> {
    const ROW_LEVEL: bool = is_sparse::<T>();

    fn visit_access(_visit: &mut dyn FnMut(AccessKey, AccessMode)) {}

    fn matches(world: &World, archetype: &Archetype) -> bool {
        table_matches::<T>(world, archetype)
    }

    fn filter_rows(
        world: &World,
        archetype: &Archetype,
        _since: u64,
        first_row: usize,
        mask: &mut [bool],
    ) -> Result<(), EcsError> {
        if is_sparse::<T>() {
            filter_sparse_presence::<T>(world, archetype, first_row, mask, true)?;
        }
        Ok(())
    }
}

impl<T: Component> QueryFilter for Without<T> {
    const ROW_LEVEL: bool = is_sparse::<T>();

    fn visit_access(_visit: &mut dyn FnMut(AccessKey, AccessMode)) {}

    fn matches(world: &World, archetype: &Archetype) -> bool {
        match T::STORAGE {
            StorageType::Table => !world
                .component_id::<T>()
                .is_some_and(|id| archetype.contains(id)),
            StorageType::SparseSet => true,
        }
    }

    fn filter_rows(
        world: &World,
        archetype: &Archetype,
        _since: u64,
        first_row: usize,
        mask: &mut [bool],
    ) -> Result<(), EcsError> {
        if is_sparse::<T>() {
            filter_sparse_presence::<T>(world, archetype, first_row, mask, false)?;
        }
        Ok(())
    }
}

impl<T: Component> QueryFilter for Changed<T> {
    const ROW_LEVEL: bool = true;

    fn visit_access(visit: &mut dyn FnMut(AccessKey, AccessMode)) {
        visit(AccessKey::component::<T>(), AccessMode::Read);
    }

    fn matches(world: &World, archetype: &Archetype) -> bool {
        table_matches::<T>(world, archetype)
    }

    fn filter_rows(
        world: &World,
        archetype: &Archetype,
        since: u64,
        first_row: usize,
        mask: &mut [bool],
    ) -> Result<(), EcsError> {
        filter_ticks::<T>(world, archetype, first_row, mask, |_, changed| {
            changed > since
        })
    }
}

impl<T: Component> QueryFilter for Added<T> {
    const ROW_LEVEL: bool = true;

    fn visit_access(visit: &mut dyn FnMut(AccessKey, AccessMode)) {
        visit(AccessKey::component::<T>(), AccessMode::Read);
    }

    fn matches(world: &World, archetype: &Archetype) -> bool {
        table_matches::<T>(world, archetype)
    }

    fn filter_rows(
        world: &World,
        archetype: &Archetype,
        since: u64,
        first_row: usize,
        mask: &mut [bool],
    ) -> Result<(), EcsError> {
        filter_ticks::<T>(world, archetype, first_row, mask, |added, _| added > since)
    }
}

macro_rules! impl_query_filter_tuple {
    ($($name:ident),+) => {
        impl<$($name: QueryFilter),+> QueryFilter for ($($name,)+) {
            const ROW_LEVEL: bool = $($name::ROW_LEVEL)||+;

            fn visit_access(visit: &mut dyn FnMut(AccessKey, AccessMode)) {
                $($name::visit_access(visit);)+
            }

            fn matches(world: &World, archetype: &Archetype) -> bool {
                $($name::matches(world, archetype))&&+
            }

            fn filter_rows(
                world: &World,
                archetype: &Archetype,
                since: u64,
                first_row: usize,
                mask: &mut [bool],
            ) -> Result<(), EcsError> {
                $(
                    if $name::ROW_LEVEL {
                        $name::filter_rows(world, archetype, since, first_row, mask)?;
                    }
                )+
                Ok(())
            }
        }
    };
}

impl_query_filter_tuple!(F0);
impl_query_filter_tuple!(F0, F1);
impl_query_filter_tuple!(F0, F1, F2);
impl_query_filter_tuple!(F0, F1, F2, F3);
impl_query_filter_tuple!(F0, F1, F2, F3, F4);
impl_query_filter_tuple!(F0, F1, F2, F3, F4, F5);
impl_query_filter_tuple!(F0, F1, F2, F3, F4, F5, F6);
impl_query_filter_tuple!(F0, F1, F2, F3, F4, F5, F6, F7);
impl_query_filter_tuple!(F0, F1, F2, F3, F4, F5, F6, F7, F8);
impl_query_filter_tuple!(F0, F1, F2, F3, F4, F5, F6, F7, F8, F9);
impl_query_filter_tuple!(F0, F1, F2, F3, F4, F5, F6, F7, F8, F9, F10);
impl_query_filter_tuple!(F0, F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11);

/// Checks that `Q` never accesses a component mutably together with another
/// access of the same component. Allocation-free: the access list is visited
/// twice instead of collected.
#[track_caller]
pub(crate) fn validate_aliasing<Q: QueryData>() -> Result<(), EcsError> {
    let mut conflict: Option<AccessKey> = None;
    let mut outer = 0_usize;
    Q::visit_access(&mut |key_a, mode_a| {
        let mut inner = 0_usize;
        Q::visit_access(&mut |key_b, mode_b| {
            let writes = mode_a == AccessMode::Write || mode_b == AccessMode::Write;
            if inner != outer && key_a == key_b && writes && conflict.is_none() {
                conflict = Some(key_a);
            }
            inner += 1;
        });
        outer += 1;
    });
    match conflict {
        Some(key) => {
            Err(EcsError::new(EcsErrorKind::QueryAliasing).with_detail(format!("{key:?}")))
        }
        None => Ok(()),
    }
}

/// A validated query over a world. Create it with [`World::query`],
/// [`World::query_filtered`] or, inside systems, `SystemCtx::query`.
pub struct Query<'w, Q: QueryData, F: QueryFilter = ()> {
    world: &'w World,
    since: u64,
    marker: PhantomData<fn() -> (Q, F)>,
}

impl<'w, Q: QueryData, F: QueryFilter> Query<'w, Q, F> {
    #[track_caller]
    pub(crate) fn new(world: &'w World, since: u64) -> Result<Self, EcsError> {
        validate_aliasing::<Q>()?;
        Ok(Self {
            world,
            since,
            marker: PhantomData,
        })
    }

    /// Sets the change-detection baseline: [`Changed`] and [`Added`] pass for
    /// changes stamped after `tick`.
    #[must_use]
    pub fn since(mut self, tick: u64) -> Self {
        self.since = tick;
        self
    }

    /// Change-detection baseline of this query.
    pub const fn baseline(&self) -> u64 {
        self.since
    }

    /// Calls `f` for every matching entity, archetypes in creation order and
    /// rows in table order.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::BorrowConflict`] if another live borrow conflicts.
    #[track_caller]
    pub fn for_each(&self, mut f: impl FnMut(Q::Item<'_>)) -> Result<(), EcsError> {
        self.try_for_each(|item| {
            f(item);
            Ok(())
        })
    }

    /// Like [`Query::for_each`], stopping at the first error `f` returns.
    ///
    /// # Errors
    ///
    /// The first error of `f`, or [`EcsErrorKind::BorrowConflict`].
    #[track_caller]
    pub fn try_for_each(
        &self,
        mut f: impl FnMut(Q::Item<'_>) -> Result<(), EcsError>,
    ) -> Result<(), EcsError> {
        let caller = Location::caller();
        let world = self.world;
        let mut mask: Vec<bool> = Vec::new();
        for archetype in world.archetypes.iter() {
            if archetype.is_empty()
                || !Q::matches(world, archetype)
                || !F::matches(world, archetype)
            {
                continue;
            }
            if F::ROW_LEVEL {
                mask.clear();
                mask.resize(archetype.len(), true);
                F::filter_rows(world, archetype, self.since, 0, &mut mask)
                    .map_err(|error| error.at(caller))?;
            }
            let mut fetch = Q::fetch(world, archetype).map_err(|error| error.at(caller))?;
            for (row, &entity) in archetype.entities().iter().enumerate() {
                if F::ROW_LEVEL && !mask.get(row).copied().unwrap_or(false) {
                    continue;
                }
                if let Some(item) = Q::get(&mut fetch, row, entity) {
                    f(item)?;
                }
            }
        }
        Ok(())
    }

    /// Calls `f` with the item of `entity`.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::StaleEntity`], [`EcsErrorKind::MissingComponent`] if
    /// `entity` does not match the query, or [`EcsErrorKind::BorrowConflict`].
    #[track_caller]
    pub fn get<R>(&self, entity: Entity, f: impl FnOnce(Q::Item<'_>) -> R) -> Result<R, EcsError> {
        let caller = Location::caller();
        self.get_at(entity, f).map_err(|error| error.at(caller))
    }

    fn get_at<R>(&self, entity: Entity, f: impl FnOnce(Q::Item<'_>) -> R) -> Result<R, EcsError> {
        let world = self.world;
        let location = world.entities.require(entity)?;
        let no_match = || {
            EcsError::new(EcsErrorKind::MissingComponent).with_detail(format!(
                "{entity} does not match `{}`",
                std::any::type_name::<Q>()
            ))
        };
        let archetype = world
            .archetypes
            .get(location.archetype)
            .ok_or_else(|| internal::<Q>("unknown archetype"))?;
        if !Q::matches(world, archetype) || !F::matches(world, archetype) {
            return Err(no_match());
        }
        if F::ROW_LEVEL {
            let mut mask = [true];
            F::filter_rows(world, archetype, self.since, location.row, &mut mask)?;
            if !mask[0] {
                return Err(no_match());
            }
        }
        let mut fetch = Q::fetch(world, archetype)?;
        Q::get(&mut fetch, location.row, entity)
            .map(f)
            .ok_or_else(no_match)
    }

    /// Number of matching entities.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::BorrowConflict`] if another live borrow conflicts.
    #[track_caller]
    pub fn count(&self) -> Result<usize, EcsError> {
        let mut count = 0_usize;
        self.for_each(|_| count += 1)?;
        Ok(count)
    }
}
