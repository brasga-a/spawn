//! Deferred structural changes (ADR-0011 §5).

use std::fmt;

use crate::bundle::Bundle;
use crate::entity::Entity;
use crate::error::{EcsError, EcsErrorKind};
use crate::world::World;

type CommandFn = Box<dyn FnOnce(&mut World) -> Result<(), EcsError> + Send + Sync>;

/// Buffer of structural changes (spawn, despawn, insert, remove) recorded
/// while the world is shared and applied later, in recording order, by
/// [`Commands::apply`].
///
/// The scheduler gives every system its own buffer and applies them at the
/// end of each stage in system order, never completion order
/// (`SPN-INV-046`).
///
/// ```
/// use spawn_ecs::{Commands, Component, World};
///
/// struct Marker;
/// impl Component for Marker {}
///
/// let mut world = World::new();
/// let mut commands = Commands::new();
/// let entity = commands.spawn(&world, Marker)?;
/// assert!(!world.is_alive(entity));
/// commands.apply(&mut world)?;
/// assert!(world.contains::<Marker>(entity)?);
/// # Ok::<(), spawn_ecs::EcsError>(())
/// ```
#[derive(Default)]
pub struct Commands {
    world_id: Option<u64>,
    queue: Vec<CommandFn>,
}

impl fmt::Debug for Commands {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Commands")
            .field("world_id", &self.world_id)
            .field("len", &self.queue.len())
            .finish()
    }
}

impl Commands {
    /// Empty buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of recorded commands.
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// Whether no command is recorded.
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Drops every recorded command. Entities already reserved by
    /// [`Commands::spawn`] still become live (without components) at the next
    /// structural change of their world.
    pub fn clear(&mut self) {
        self.queue.clear();
    }

    /// Reserves an entity in `world` now and records spawning it with
    /// `bundle`. The returned entity becomes alive when the buffer is applied
    /// to the same world.
    ///
    /// # Errors
    ///
    /// [`EcsErrorKind::EntityLimit`] if the world's limit is reached and
    /// [`EcsErrorKind::WorldMismatch`] if the buffer already reserved
    /// entities in another world.
    #[track_caller]
    pub fn spawn<B: Bundle>(&mut self, world: &World, bundle: B) -> Result<Entity, EcsError> {
        self.bind(world.id())?;
        let entity = world.entities.reserve()?;
        self.queue
            .push(Box::new(move |world| world.insert(entity, bundle)));
        Ok(entity)
    }

    /// Records despawning `entity`.
    pub fn despawn(&mut self, entity: Entity) {
        self.queue
            .push(Box::new(move |world| world.despawn(entity)));
    }

    /// Records inserting `bundle` on `entity`.
    pub fn insert<B: Bundle>(&mut self, entity: Entity, bundle: B) {
        self.queue
            .push(Box::new(move |world| world.insert(entity, bundle)));
    }

    /// Records removing bundle `B` from `entity`.
    pub fn remove<B: Bundle>(&mut self, entity: Entity) {
        self.queue
            .push(Box::new(move |world| world.remove::<B>(entity)));
    }

    /// Applies every recorded command in recording order and empties the
    /// buffer. A failing command (for example inserting on an entity an
    /// earlier command despawned) does not stop the others.
    ///
    /// # Errors
    ///
    /// The first failing command's error, after all commands ran;
    /// [`EcsErrorKind::WorldMismatch`] (nothing applied) if the buffer reserved
    /// entities in another world.
    #[track_caller]
    pub fn apply(&mut self, world: &mut World) -> Result<(), EcsError> {
        if let Some(id) = self.world_id
            && id != world.id()
        {
            return Err(
                EcsError::new(EcsErrorKind::WorldMismatch).with_detail(format!(
                    "buffer reserved in world {id}, applied to world {}",
                    world.id()
                )),
            );
        }
        world.flush_reserved()?;
        let mut first_error = None;
        for command in self.queue.drain(..) {
            if let Err(error) = command(world)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        self.world_id = None;
        first_error.map_or(Ok(()), Err)
    }

    #[track_caller]
    fn bind(&mut self, world_id: u64) -> Result<(), EcsError> {
        match self.world_id {
            Some(id) if id != world_id => Err(EcsError::new(EcsErrorKind::WorldMismatch)
                .with_detail(format!(
                    "buffer bound to world {id}, used with world {world_id}"
                ))),
            _ => {
                self.world_id = Some(world_id);
                Ok(())
            }
        }
    }
}
