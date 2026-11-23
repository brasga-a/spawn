//! Borrow guards returned by [`crate::World::get`], [`crate::World::resource`]
//! and [`crate::World::resource_mut`].
//!
//! Storage sits behind non-blocking `RwLock`s. The standard library's mapped
//! guards are not stable yet, so these wrappers keep the whole storage guard
//! and point at one value inside it.

use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::{RwLockReadGuard, RwLockWriteGuard};

use crate::storage::{Column, SparseSet};

/// Shared borrow of one component value. Holds a read lock on its column
/// (or sparse set) until dropped, so a conflicting mutable query fails with
/// [`crate::EcsErrorKind::BorrowConflict`] meanwhile.
pub struct ComponentRef<'w, T> {
    inner: RefInner<'w, T>,
}

enum RefInner<'w, T> {
    Table {
        column: RwLockReadGuard<'w, Column<T>>,
        row: usize,
    },
    Sparse {
        set: RwLockReadGuard<'w, SparseSet<T>>,
        dense: usize,
    },
}

impl<'w, T> ComponentRef<'w, T> {
    /// `None` if `row` is out of range.
    pub(crate) fn table(column: RwLockReadGuard<'w, Column<T>>, row: usize) -> Option<Self> {
        column.data.get(row)?;
        Some(Self {
            inner: RefInner::Table { column, row },
        })
    }

    /// `None` if `dense` is out of range.
    pub(crate) fn sparse(set: RwLockReadGuard<'w, SparseSet<T>>, dense: usize) -> Option<Self> {
        set.dense.get(dense)?;
        Some(Self {
            inner: RefInner::Sparse { set, dense },
        })
    }
}

impl<T> Deref for ComponentRef<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // In range: checked at construction, and the read guard keeps the
        // storage unchanged for the guard's lifetime.
        match &self.inner {
            RefInner::Table { column, row } => &column.data[*row],
            RefInner::Sparse { set, dense } => &set.dense[*dense],
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for ComponentRef<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

/// Shared borrow of a resource. Holds its read lock until dropped.
pub struct Res<'w, R>(pub(crate) RwLockReadGuard<'w, R>);

impl<R> Deref for Res<'_, R> {
    type Target = R;

    fn deref(&self) -> &R {
        &self.0
    }
}

impl<R: fmt::Debug> fmt::Debug for Res<'_, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

/// Mutable borrow of a resource. Holds its write lock until dropped.
pub struct ResMut<'w, R>(pub(crate) RwLockWriteGuard<'w, R>);

impl<R> Deref for ResMut<'_, R> {
    type Target = R;

    fn deref(&self) -> &R {
        &self.0
    }
}

impl<R> DerefMut for ResMut<'_, R> {
    fn deref_mut(&mut self) -> &mut R {
        &mut self.0
    }
}

impl<R: fmt::Debug> fmt::Debug for ResMut<'_, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}
