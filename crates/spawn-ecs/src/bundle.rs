//! Bundles: groups of components inserted or removed together.

use crate::component::{Component, ComponentId, Components, StorageType};
use crate::entity::Entity;
use crate::error::{EcsError, EcsErrorKind};
use crate::storage::{AnySparseSet, Archetype, column_lock_mut, sparse_lock_mut};

/// A group of components spawned, inserted or removed together.
///
/// Implemented for every [`Component`], for `()`, and for tuples of up to
/// twelve bundles (nested tuples work too). A bundle may not contain the same
/// component type twice ([`EcsErrorKind::DuplicateComponent`]).
///
/// Custom bundles can be written by forwarding to the members:
///
/// ```
/// use spawn_ecs::{Bundle, BundleRegistrar, BundleWriter, Component, EcsError};
///
/// struct Position([f32; 3]);
/// impl Component for Position {}
/// struct Velocity([f32; 3]);
/// impl Component for Velocity {}
///
/// struct Body {
///     position: Position,
///     velocity: Velocity,
/// }
///
/// impl Bundle for Body {
///     fn register(registrar: &mut BundleRegistrar<'_>) {
///         registrar.register::<Position>();
///         registrar.register::<Velocity>();
///     }
///     fn write(self, writer: &mut BundleWriter<'_>) -> Result<(), EcsError> {
///         writer.write(self.position)?;
///         writer.write(self.velocity)
///     }
/// }
/// ```
pub trait Bundle: Send + Sync + 'static {
    /// Registers every component type of the bundle, in declaration order.
    fn register(registrar: &mut BundleRegistrar<'_>);

    /// Moves every component value into the world.
    ///
    /// # Errors
    ///
    /// Propagates [`BundleWriter::write`] errors.
    fn write(self, writer: &mut BundleWriter<'_>) -> Result<(), EcsError>;
}

/// Collects the component types of a [`Bundle`]; see [`Bundle::register`].
pub struct BundleRegistrar<'a> {
    pub(crate) components: &'a mut Components,
    pub(crate) ids: &'a mut Vec<ComponentId>,
}

impl BundleRegistrar<'_> {
    /// Registers component type `T` as part of the bundle.
    pub fn register<T: Component>(&mut self) {
        let (id, _) = self.components.register::<T>();
        self.ids.push(id);
    }
}

/// Destination of a [`Bundle`]'s values; see [`Bundle::write`].
pub struct BundleWriter<'a> {
    pub(crate) components: &'a Components,
    pub(crate) archetype: &'a mut Archetype,
    pub(crate) row: usize,
    pub(crate) sparse_sets: &'a mut [Option<Box<dyn AnySparseSet>>],
    pub(crate) entity: Entity,
    pub(crate) tick: u64,
}

impl BundleWriter<'_> {
    /// Stores `value` on the entity being written, replacing any previous
    /// value of the same type (which counts as a change).
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::Internal`] if `T` was not registered by
    /// [`Bundle::register`] or storage is inconsistent.
    #[track_caller]
    pub fn write<T: Component>(&mut self, value: T) -> Result<(), EcsError> {
        let internal = |detail: &str| {
            EcsError::new(EcsErrorKind::Internal)
                .with_detail(format!("{detail} for `{}`", std::any::type_name::<T>()))
        };
        let id = self
            .components
            .id_of::<T>()
            .ok_or_else(|| internal("component written but not registered by the bundle"))?;
        match T::STORAGE {
            StorageType::Table => {
                let column = self
                    .archetype
                    .column_mut(id)
                    .and_then(column_lock_mut::<T>)
                    .ok_or_else(|| internal("missing table column"))?
                    .get_mut()
                    .map_err(|failure| failure.into_error::<T>())?;
                if column.write(self.row, value, self.tick) {
                    Ok(())
                } else {
                    Err(internal("table row out of range"))
                }
            }
            StorageType::SparseSet => {
                let set = self
                    .sparse_sets
                    .get_mut(id.index())
                    .and_then(Option::as_mut)
                    .and_then(|set| sparse_lock_mut::<T>(set.as_mut()))
                    .ok_or_else(|| internal("missing sparse set"))?
                    .get_mut()
                    .map_err(|failure| failure.into_error::<T>())?;
                if set.insert(self.entity, value, self.tick) {
                    Ok(())
                } else {
                    Err(EcsError::new(EcsErrorKind::EntityLimit)
                        .with_detail("sparse set dense index space exhausted"))
                }
            }
        }
    }
}

impl<C: Component> Bundle for C {
    fn register(registrar: &mut BundleRegistrar<'_>) {
        registrar.register::<C>();
    }

    fn write(self, writer: &mut BundleWriter<'_>) -> Result<(), EcsError> {
        writer.write(self)
    }
}

macro_rules! impl_bundle_tuple {
    ($($name:ident),*) => {
        impl<$($name: Bundle),*> Bundle for ($($name,)*) {
            #[allow(unused_variables)]
            fn register(registrar: &mut BundleRegistrar<'_>) {
                $($name::register(registrar);)*
            }

            #[allow(non_snake_case, unused_variables)]
            fn write(self, writer: &mut BundleWriter<'_>) -> Result<(), EcsError> {
                let ($($name,)*) = self;
                $($name.write(writer)?;)*
                Ok(())
            }
        }
    };
}

impl_bundle_tuple!();
impl_bundle_tuple!(B0);
impl_bundle_tuple!(B0, B1);
impl_bundle_tuple!(B0, B1, B2);
impl_bundle_tuple!(B0, B1, B2, B3);
impl_bundle_tuple!(B0, B1, B2, B3, B4);
impl_bundle_tuple!(B0, B1, B2, B3, B4, B5);
impl_bundle_tuple!(B0, B1, B2, B3, B4, B5, B6);
impl_bundle_tuple!(B0, B1, B2, B3, B4, B5, B6, B7);
impl_bundle_tuple!(B0, B1, B2, B3, B4, B5, B6, B7, B8);
impl_bundle_tuple!(B0, B1, B2, B3, B4, B5, B6, B7, B8, B9);
impl_bundle_tuple!(B0, B1, B2, B3, B4, B5, B6, B7, B8, B9, B10);
impl_bundle_tuple!(B0, B1, B2, B3, B4, B5, B6, B7, B8, B9, B10, B11);
