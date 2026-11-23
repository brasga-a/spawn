//! Declared data access of systems and queries (ADR-0011 §6, §8, §9).

use std::any::{TypeId, type_name};
use std::fmt;

use crate::component::Component;
use crate::world::Resource;

/// Whether an access key names a component type or a resource type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessKind {
    /// A [`Component`] type.
    Component,
    /// A [`Resource`] type.
    Resource,
}

/// Read or write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessMode {
    /// Shared, read-only access.
    Read,
    /// Exclusive, mutable access.
    Write,
}

/// One accessed type: component or resource, identified by `TypeId`.
#[derive(Clone, Copy)]
pub struct AccessKey {
    kind: AccessKind,
    type_id: TypeId,
    name: &'static str,
}

impl AccessKey {
    /// Key of component type `T`.
    pub fn component<T: Component>() -> Self {
        Self {
            kind: AccessKind::Component,
            type_id: TypeId::of::<T>(),
            name: type_name::<T>(),
        }
    }

    /// Key of resource type `R`.
    pub fn resource<R: Resource>() -> Self {
        Self {
            kind: AccessKind::Resource,
            type_id: TypeId::of::<R>(),
            name: type_name::<R>(),
        }
    }

    /// Component or resource.
    pub const fn kind(&self) -> AccessKind {
        self.kind
    }

    /// Rust type name, for diagnostics only.
    pub const fn name(&self) -> &'static str {
        self.name
    }
}

impl PartialEq for AccessKey {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.type_id == other.type_id
    }
}

impl Eq for AccessKey {}

impl fmt::Debug for AccessKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            AccessKind::Component => "component",
            AccessKind::Resource => "resource",
        };
        write!(f, "{kind} `{}`", self.name)
    }
}

/// Set of types a system reads and writes.
///
/// The scheduler uses it to build the conflict graph (two systems conflict
/// when one writes a type the other reads or writes) and checks every query
/// and resource borrow a system makes against it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Access {
    reads: Vec<AccessKey>,
    writes: Vec<AccessKey>,
}

impl Access {
    /// Empty access: touches no data.
    pub const fn new() -> Self {
        Self {
            reads: Vec::new(),
            writes: Vec::new(),
        }
    }

    /// Adds `key` with `mode`. A write subsumes a read of the same key.
    pub fn add(&mut self, key: AccessKey, mode: AccessMode) {
        match mode {
            AccessMode::Read => {
                if !self.reads.contains(&key) && !self.writes.contains(&key) {
                    self.reads.push(key);
                }
            }
            AccessMode::Write => {
                self.reads.retain(|read| *read != key);
                if !self.writes.contains(&key) {
                    self.writes.push(key);
                }
            }
        }
    }

    /// Whether `key` may be accessed with `mode` under this declaration.
    pub fn allows(&self, key: &AccessKey, mode: AccessMode) -> bool {
        match mode {
            AccessMode::Read => self.reads.contains(key) || self.writes.contains(key),
            AccessMode::Write => self.writes.contains(key),
        }
    }

    /// Whether running `self` and `other` at the same time could race: one
    /// writes a key the other reads or writes.
    pub fn conflicts_with(&self, other: &Self) -> bool {
        self.writes
            .iter()
            .any(|key| other.reads.contains(key) || other.writes.contains(key))
            || other.writes.iter().any(|key| self.reads.contains(key))
    }

    /// Declared read-only keys.
    pub fn reads(&self) -> &[AccessKey] {
        &self.reads
    }

    /// Declared written keys.
    pub fn writes(&self) -> &[AccessKey] {
        &self.writes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct A;
    impl Component for A {}
    struct B;
    impl Component for B {}
    struct R;
    impl Resource for R {}

    #[test]
    fn conflicts_need_a_write() {
        let mut read_a = Access::new();
        read_a.add(AccessKey::component::<A>(), AccessMode::Read);
        let mut read_a2 = Access::new();
        read_a2.add(AccessKey::component::<A>(), AccessMode::Read);
        let mut write_a = Access::new();
        write_a.add(AccessKey::component::<A>(), AccessMode::Write);
        let mut write_b = Access::new();
        write_b.add(AccessKey::component::<B>(), AccessMode::Write);
        write_b.add(AccessKey::resource::<R>(), AccessMode::Read);

        assert!(!read_a.conflicts_with(&read_a2));
        assert!(read_a.conflicts_with(&write_a));
        assert!(write_a.conflicts_with(&read_a));
        assert!(!write_a.conflicts_with(&write_b));
        assert!(write_a.allows(&AccessKey::component::<A>(), AccessMode::Read));
        assert!(!read_a.allows(&AccessKey::component::<A>(), AccessMode::Write));
        // A component and a resource of the same Rust type are distinct keys.
        assert_ne!(AccessKey::component::<A>(), AccessKey::resource::<R>());
    }

    #[test]
    fn write_subsumes_read() {
        let mut access = Access::new();
        access.add(AccessKey::component::<A>(), AccessMode::Read);
        access.add(AccessKey::component::<A>(), AccessMode::Write);
        access.add(AccessKey::component::<A>(), AccessMode::Read);
        assert!(access.reads().is_empty());
        assert_eq!(access.writes().len(), 1);
    }
}
