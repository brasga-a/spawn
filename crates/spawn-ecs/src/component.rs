//! Component trait, storage declaration and the per-world component registry
//! (ADR-0011 §3, §10).

use std::any::{TypeId, type_name};
use std::collections::HashMap;

use crate::storage::{AnyColumn, AnySparseSet, Column, Locked, SparseSet};

/// Plain data attached to entities.
///
/// Components are owned by the crate that owns the concept (ADR-0011 §10);
/// `spawn-ecs` defines none. Each type declares its storage through
/// [`Component::STORAGE`], read once when the type is registered in a world:
///
/// ```
/// use spawn_ecs::{Component, StorageType};
///
/// struct Velocity([f32; 3]);
/// impl Component for Velocity {}
///
/// // Added and removed often: keep it out of archetype tables.
/// struct Stunned;
/// impl Component for Stunned {
///     const STORAGE: StorageType = StorageType::SparseSet;
/// }
/// ```
///
/// `Send + Sync` keeps components usable from the parallel scheduler of
/// ADR-0012 once it exists.
pub trait Component: Send + Sync + 'static {
    /// Storage used for this component type. Defaults to archetype tables.
    const STORAGE: StorageType = StorageType::Table;
}

/// Where a component type's values are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StorageType {
    /// Archetype tables: dense columns per combination of components. Fastest
    /// iteration; adding or removing the component moves the entity to another
    /// table.
    Table,
    /// Sparse set keyed by entity index: cheap to add and remove, slower to
    /// iterate together with other components. For tags and short-lived
    /// effects.
    SparseSet,
}

/// Per-world identifier of a registered component type, in registration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ComponentId(u32);

impl ComponentId {
    pub(crate) const fn index(self) -> usize {
        self.0 as usize
    }

    /// Id at registry position `index` (registry positions fit in `u32`).
    pub(crate) fn from_index(index: usize) -> Self {
        Self(u32::try_from(index).unwrap_or(u32::MAX))
    }
}

pub(crate) struct ComponentInfo {
    pub(crate) name: &'static str,
    pub(crate) storage: StorageType,
    pub(crate) new_column: fn() -> Box<dyn AnyColumn>,
    pub(crate) new_sparse_set: fn() -> Box<dyn AnySparseSet>,
}

/// Registry of the component types known to one world.
///
/// Lookups use a hash map keyed by `TypeId`; nothing iterates it, so its
/// order never affects results (`SPN-INV-046`).
pub(crate) struct Components {
    infos: Vec<ComponentInfo>,
    by_type: HashMap<TypeId, ComponentId>,
}

fn new_column<T: Component>() -> Box<dyn AnyColumn> {
    Box::new(Locked::new(Column::<T>::new()))
}

fn new_sparse_set<T: Component>() -> Box<dyn AnySparseSet> {
    Box::new(Locked::new(SparseSet::<T>::new()))
}

impl Components {
    pub(crate) fn new() -> Self {
        Self {
            infos: Vec::new(),
            by_type: HashMap::new(),
        }
    }

    /// Registers `T` if needed; returns its id and whether it was new.
    pub(crate) fn register<T: Component>(&mut self) -> (ComponentId, bool) {
        if let Some(&id) = self.by_type.get(&TypeId::of::<T>()) {
            return (id, false);
        }
        // More than `u32::MAX` component types cannot be declared in a program.
        let id = ComponentId::from_index(self.infos.len());
        self.infos.push(ComponentInfo {
            name: type_name::<T>(),
            storage: T::STORAGE,
            new_column: new_column::<T>,
            new_sparse_set: new_sparse_set::<T>,
        });
        self.by_type.insert(TypeId::of::<T>(), id);
        (id, true)
    }

    pub(crate) fn id_of<T: Component>(&self) -> Option<ComponentId> {
        self.by_type.get(&TypeId::of::<T>()).copied()
    }

    pub(crate) fn info(&self, id: ComponentId) -> Option<&ComponentInfo> {
        self.infos.get(id.index())
    }

    pub(crate) fn len(&self) -> usize {
        self.infos.len()
    }
}
