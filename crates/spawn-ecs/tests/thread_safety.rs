//! Thread-safety tests: `World` and `Commands` are `Send + Sync`, shared
//! reads and entity reservation work across threads, and a panic during a
//! mutable borrow poisons only the storage it borrowed (`ECS-0013`).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::thread;

use spawn_ecs::{Commands, Component, EcsErrorKind, Entity, Resource, StorageType, World};

#[derive(Debug, Clone, Copy, PartialEq)]
struct Position(f32);
impl Component for Position {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Velocity(f32);
impl Component for Velocity {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Tag(u8);
impl Component for Tag {
    const STORAGE: StorageType = StorageType::SparseSet;
}

#[derive(Debug, PartialEq)]
struct Gravity(f32);
impl Resource for Gravity {}

#[cfg(test)]
const fn assert_send_sync<T: Send + Sync>() {}

#[test]
#[cfg(test)]
fn world_and_commands_are_send_and_sync() {
    const {
        assert_send_sync::<World>();
        assert_send_sync::<Commands>();
    }
}

#[test]
#[cfg(test)]
fn world_moves_to_another_thread_and_back() {
    let mut world = World::new();
    let entity = world.spawn((Position(1.0), Tag(3))).unwrap();
    world.insert_resource(Gravity(9.8));
    let world = thread::spawn(move || {
        world.get_mut::<Position>(entity).unwrap().0 = 2.0;
        world
    })
    .join()
    .unwrap();
    assert_eq!(*world.get::<Position>(entity).unwrap(), Position(2.0));
    assert_eq!(*world.get::<Tag>(entity).unwrap(), Tag(3));
    assert_eq!(*world.resource::<Gravity>().unwrap(), Gravity(9.8));
}

#[test]
#[cfg(test)]
fn shared_world_serves_reads_and_reservations_from_many_threads() {
    let mut world = World::new();
    for i in 0..64_u8 {
        world
            .spawn((Position(f32::from(i)), Velocity(1.0), Tag(i)))
            .unwrap();
    }
    world.insert_resource(Gravity(9.8));
    let expected: f32 = (0..64_u8).map(f32::from).sum();

    let buffers: Vec<(f32, Commands, Vec<Entity>)> = thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let world = &world;
                scope.spawn(move || {
                    let mut sum = 0.0;
                    world
                        .query::<(&Position, &Velocity, &Tag)>()
                        .unwrap()
                        .for_each(|(position, _, _)| sum += position.0)
                        .unwrap();
                    assert_eq!(world.resource::<Gravity>().unwrap().0, 9.8);
                    let mut commands = Commands::new();
                    let spawned = (0..16)
                        .map(|_| commands.spawn(world, Position(-1.0)).unwrap())
                        .collect();
                    (sum, commands, spawned)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });

    let mut reserved = Vec::new();
    for (sum, mut commands, spawned) in buffers {
        assert_eq!(sum, expected);
        commands.apply(&mut world).unwrap();
        reserved.extend(spawned);
    }
    reserved.sort();
    reserved.dedup();
    assert_eq!(reserved.len(), 64, "reservations from threads collided");
    assert_eq!(world.len(), 128);
    for entity in reserved {
        assert_eq!(*world.get::<Position>(entity).unwrap(), Position(-1.0));
    }
}

#[test]
#[cfg(test)]
fn panic_during_mutable_borrow_poisons_only_that_storage() {
    let mut world = World::new();
    let entity = world.spawn((Position(0.0), Velocity(1.0), Tag(1))).unwrap();
    world.insert_resource(Gravity(9.8));

    let panicked = catch_unwind(AssertUnwindSafe(|| {
        world
            .query::<&mut Position>()
            .unwrap()
            .for_each(|_| panic!("system bug"))
    }));
    assert!(panicked.is_err());
    let panicked = catch_unwind(AssertUnwindSafe(|| {
        let _gravity = world.resource_mut::<Gravity>().unwrap();
        panic!("system bug");
    }));
    assert!(panicked.is_err());

    let err = world.get::<Position>(entity).unwrap_err();
    assert_eq!(err.kind(), EcsErrorKind::Poisoned);
    assert!(err.to_string().contains("ECS-0013"), "{err}");
    assert_eq!(
        world
            .query::<&Position>()
            .unwrap()
            .count()
            .unwrap_err()
            .kind(),
        EcsErrorKind::Poisoned
    );
    assert_eq!(
        world.get_mut::<Position>(entity).unwrap_err().kind(),
        EcsErrorKind::Poisoned
    );
    assert_eq!(
        world.resource::<Gravity>().unwrap_err().kind(),
        EcsErrorKind::Poisoned
    );

    // Storage the panic never borrowed is untouched.
    assert_eq!(*world.get::<Velocity>(entity).unwrap(), Velocity(1.0));
    assert_eq!(*world.get::<Tag>(entity).unwrap(), Tag(1));

    // Structural changes through the poisoned column fail instead of using it.
    assert_eq!(
        world.despawn(entity).unwrap_err().kind(),
        EcsErrorKind::Poisoned
    );
    // A poisoned resource can still be taken back out and replaced.
    assert_eq!(world.remove_resource::<Gravity>(), Some(Gravity(9.8)));
    world.insert_resource(Gravity(1.6));
    assert_eq!(*world.resource::<Gravity>().unwrap(), Gravity(1.6));
}
