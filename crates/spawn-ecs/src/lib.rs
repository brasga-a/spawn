//! `spawn-ecs`: entity identity, component storage, queries and system
//! scheduling ([ADR-0011](../../../docs/adr/0011-ecs-architecture.md)).
//!
//! - [`Entity`]: 64-bit generational id; stale ids are rejected with
//!   [`EcsErrorKind::StaleEntity`], never resolved to another entity.
//! - Storage: archetype tables by default, sparse sets per component type
//!   opting in through [`Component::STORAGE`].
//! - [`Query`]: typed data (`&T`, `&mut T`, [`Entity`], tuples) and filters
//!   ([`With`], [`Without`], [`Changed`], [`Added`]); aliasing is rejected when
//!   the query is created.
//! - Change detection by a `u64` world change tick ([`World::change_tick`]).
//! - [`Commands`]: structural changes deferred to sync points and applied in
//!   system order.
//! - [`Schedule`]: ordered stages, explicit `before`/`after` constraints,
//!   declared [`Access`] checked on every query and resource borrow, and the
//!   conflict graph of a future parallel executor. Execution is
//!   single-threaded until `spawn-jobs` (ADR-0012) exists.
//!
//! - [`World`] is `Send + Sync`: storage sits behind non-blocking `RwLock`s,
//!   so a conflicting borrow fails at once with
//!   [`EcsErrorKind::BorrowConflict`] and a panic during a mutable borrow
//!   poisons only that storage ([`EcsErrorKind::Poisoned`]).
//!
//! The crate is written in safe Rust; `spawn-ecs` defines no component
//! (ADR-0011 §10).
//!
//! ```
//! use spawn_ecs::{Component, Schedule, SystemDescriptor, World};
//!
//! #[derive(Debug, PartialEq)]
//! struct Position(f32);
//! impl Component for Position {}
//! struct Velocity(f32);
//! impl Component for Velocity {}
//!
//! let mut world = World::new();
//! let entity = world.spawn((Position(0.0), Velocity(2.0)))?;
//!
//! let mut schedule = Schedule::new(&["update"])?;
//! schedule.add_system(
//!     SystemDescriptor::new("integrate", |ctx| {
//!         ctx.query::<(&mut Position, &Velocity)>()?
//!             .for_each(|(mut position, velocity)| position.0 += velocity.0)
//!     })
//!     .writes::<Position>()
//!     .reads::<Velocity>(),
//! )?;
//! schedule.run(&mut world)?;
//! assert_eq!(*world.get::<Position>(entity)?, Position(2.0));
//! # Ok::<(), spawn_ecs::EcsError>(())
//! ```

#![forbid(unsafe_code)]

mod access;
mod borrow;
mod bundle;
mod commands;
mod component;
mod entity;
mod error;
pub mod query;
mod schedule;
mod storage;
mod world;

pub use access::{Access, AccessKey, AccessKind, AccessMode};
pub use borrow::{ComponentRef, Res, ResMut};
pub use bundle::{Bundle, BundleRegistrar, BundleWriter};
pub use commands::Commands;
pub use component::{Component, ComponentId, StorageType};
pub use entity::Entity;
pub use error::{EcsError, EcsErrorKind};
pub use query::{Added, Changed, Mut, Query, QueryData, QueryFilter, With, Without};
pub use schedule::{Schedule, SystemCtx, SystemDescriptor};
pub use storage::Archetype;
pub use world::{Resource, World};
