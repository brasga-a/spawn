//! Generational entity identifiers and the entity allocator (ADR-0011 §2).

use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::error::{EcsError, EcsErrorKind};
use crate::storage::ArchetypeId;

/// Generational entity identifier: a 32-bit index plus a 32-bit generation.
///
/// An `Entity` is a plain value. It stays valid only while the entity it names
/// is alive: once the entity is despawned, its index may be reused with a new
/// generation, and every API given the old `Entity` returns
/// [`EcsErrorKind::StaleEntity`] (`SPN-INV-035`) instead of touching the new
/// entity.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Entity {
    index: u32,
    generation: u32,
}

impl Entity {
    pub(crate) const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    /// Slot index of this entity (reused after despawn).
    pub const fn index(self) -> u32 {
        self.index
    }

    /// Generation of the slot when this entity was allocated.
    pub const fn generation(self) -> u32 {
        self.generation
    }

    /// Packs this entity into 64 bits: generation in the high half, index in
    /// the low half.
    pub const fn to_bits(self) -> u64 {
        ((self.generation as u64) << 32) | self.index as u64
    }

    /// Unpacks an entity from [`Entity::to_bits`].
    ///
    /// Any value is accepted: an `Entity` built from forged or outdated bits is
    /// simply stale and rejected by every world API.
    pub const fn from_bits(bits: u64) -> Self {
        Self {
            index: bits as u32,
            generation: (bits >> 32) as u32,
        }
    }
}

impl fmt::Debug for Entity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Entity({}v{})", self.index, self.generation)
    }
}

impl fmt::Display for Entity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// Where a live entity's table components are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EntityLocation {
    pub(crate) archetype: ArchetypeId,
    pub(crate) row: usize,
}

#[derive(Debug, Clone, Copy)]
struct EntityMeta {
    generation: u32,
    /// `None` while the slot is free (or retired).
    location: Option<EntityLocation>,
}

/// Entity slot allocator.
///
/// Despawned slots are reused last-in first-out with an incremented
/// generation. A slot whose generation reaches `u32::MAX` is retired and never
/// reused, so a stale `Entity` can never alias a later one.
///
/// Reservation (`reserve`) works through `&self` so systems can spawn through
/// command buffers while the world is shared (also across threads: the
/// counter is atomic); reserved entities always take
/// fresh indices and become live at the next [`Entities::take_reserved`].
#[derive(Debug)]
pub(crate) struct Entities {
    meta: Vec<EntityMeta>,
    free: Vec<u32>,
    reserved: AtomicU32,
    alive: usize,
    limit: usize,
}

/// Largest number of index slots: indices are `u32`.
const MAX_SLOTS: usize = u32::MAX as usize + 1;

impl Entities {
    pub(crate) fn new() -> Self {
        Self {
            meta: Vec::new(),
            free: Vec::new(),
            reserved: AtomicU32::new(0),
            alive: 0,
            limit: MAX_SLOTS,
        }
    }

    pub(crate) const fn alive(&self) -> usize {
        self.alive
    }

    pub(crate) const fn limit(&self) -> usize {
        self.limit
    }

    pub(crate) fn set_limit(&mut self, limit: usize) {
        self.limit = limit.min(MAX_SLOTS);
    }

    /// Location of `entity` if it is alive.
    pub(crate) fn location(&self, entity: Entity) -> Option<EntityLocation> {
        let meta = self.meta.get(entity.index as usize)?;
        if meta.generation == entity.generation {
            meta.location
        } else {
            None
        }
    }

    #[track_caller]
    pub(crate) fn require(&self, entity: Entity) -> Result<EntityLocation, EcsError> {
        match self.location(entity) {
            Some(location) => Ok(location),
            None => Err(EcsError::new(EcsErrorKind::StaleEntity).with_detail(entity.to_string())),
        }
    }

    #[track_caller]
    fn check_capacity(&self, reserved: u32) -> Result<(), EcsError> {
        let pending = self.alive + reserved as usize;
        if pending >= self.limit {
            return Err(EcsError::new(EcsErrorKind::EntityLimit)
                .with_detail(format!("limit = {}", self.limit)));
        }
        Ok(())
    }

    /// Reserves a fresh entity through `&self`; it becomes live at the next
    /// [`Entities::take_reserved`].
    #[track_caller]
    pub(crate) fn reserve(&self) -> Result<Entity, EcsError> {
        let mut reserved = self.reserved.load(Ordering::Relaxed);
        loop {
            self.check_capacity(reserved)?;
            let Ok(index) = u32::try_from(self.meta.len() + reserved as usize) else {
                return Err(EcsError::new(EcsErrorKind::EntityLimit)
                    .with_detail("32-bit entity index space exhausted"));
            };
            // Claim slot `reserved` only if no other thread claimed it first;
            // the counter is the only shared state, so `Relaxed` suffices.
            match self.reserved.compare_exchange_weak(
                reserved,
                reserved.saturating_add(1),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Ok(Entity::new(index, 0)),
                Err(current) => reserved = current,
            }
        }
    }

    /// Number of reserved entities not yet made live.
    pub(crate) fn reserved_count(&self) -> u32 {
        self.reserved.load(Ordering::Relaxed)
    }

    /// Makes every reserved entity live, calling `place` to put each into
    /// storage. Reserved entities take consecutive indices from `meta.len()`.
    pub(crate) fn take_reserved(&mut self, mut place: impl FnMut(Entity) -> EntityLocation) {
        let count = std::mem::take(self.reserved.get_mut());
        for _ in 0..count {
            // `reserve` proved every reserved index fits in `u32`.
            let Ok(index) = u32::try_from(self.meta.len()) else {
                break;
            };
            let entity = Entity::new(index, 0);
            let location = place(entity);
            self.meta.push(EntityMeta {
                generation: 0,
                location: Some(location),
            });
            self.alive += 1;
        }
    }

    /// Allocates an entity immediately. Callers flush reservations first, so
    /// fresh indices never collide with reserved ones.
    #[track_caller]
    pub(crate) fn alloc(&mut self, location: EntityLocation) -> Result<Entity, EcsError> {
        let reserved = *self.reserved.get_mut();
        self.check_capacity(reserved)?;
        if let Some(index) = self.free.pop() {
            let meta = self.meta.get_mut(index as usize).ok_or_else(|| {
                EcsError::new(EcsErrorKind::Internal).with_detail("free slot out of range")
            })?;
            meta.location = Some(location);
            self.alive += 1;
            return Ok(Entity::new(index, meta.generation));
        }
        let index = u32::try_from(self.meta.len()).map_err(|_| {
            EcsError::new(EcsErrorKind::EntityLimit)
                .with_detail("32-bit entity index space exhausted")
        })?;
        self.meta.push(EntityMeta {
            generation: 0,
            location: Some(location),
        });
        self.alive += 1;
        Ok(Entity::new(index, 0))
    }

    /// Updates the stored location of a live entity.
    pub(crate) fn set_location(&mut self, entity: Entity, location: EntityLocation) {
        if let Some(meta) = self.meta.get_mut(entity.index as usize)
            && meta.generation == entity.generation
        {
            meta.location = Some(location);
        }
    }

    /// Frees a live entity's slot, bumping its generation (or retiring it).
    pub(crate) fn free(&mut self, entity: Entity) {
        let Some(meta) = self.meta.get_mut(entity.index as usize) else {
            return;
        };
        if meta.generation != entity.generation || meta.location.is_none() {
            return;
        }
        meta.location = None;
        self.alive -= 1;
        if let Some(next) = meta.generation.checked_add(1) {
            meta.generation = next;
            if next != u32::MAX {
                self.free.push(entity.index);
            }
        }
    }

    /// Test hook: forces a slot's generation.
    #[cfg(test)]
    pub(crate) fn force_generation(&mut self, index: u32, generation: u32) {
        if let Some(meta) = self.meta.get_mut(index as usize) {
            meta.generation = generation;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_round_trip() {
        let entity = Entity::new(7, 3);
        assert_eq!(entity.to_bits(), (3_u64 << 32) | 7);
        assert_eq!(Entity::from_bits(entity.to_bits()), entity);
        assert_eq!(format!("{entity:?}"), "Entity(7v3)");
    }
}
