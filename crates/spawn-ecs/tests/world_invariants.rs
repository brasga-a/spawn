//! `spawn-ecs` invariant tests (crate `AGENTS.md` Testing Requirements,
//! `SPN-INV-035`): entity lifecycle and generation reuse, archetype moves,
//! sparse-set storage, query aliasing rejection, run-time borrow conflicts,
//! change detection, command buffers and entity limits.

use spawn_ecs::{
    Added, Changed, Commands, Component, EcsErrorKind, Entity, Mut, Resource, StorageType, With,
    Without, World,
};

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
fn positions(world: &World) -> Vec<(Entity, f32)> {
    let mut out = Vec::new();
    world
        .query::<(Entity, &Position)>()
        .unwrap()
        .for_each(|(entity, position)| out.push((entity, position.0)))
        .unwrap();
    out
}

#[test]
#[cfg(test)]
fn spawn_get_insert_remove_despawn_round_trip() {
    let mut world = World::new();
    let a = world.spawn((Position(1.0), Velocity(10.0))).unwrap();
    let b = world.spawn(Position(2.0)).unwrap();
    let c = world.spawn((Position(3.0), Tag(7))).unwrap();
    assert_eq!(world.len(), 3);

    assert_eq!(*world.get::<Position>(a).unwrap(), Position(1.0));
    assert_eq!(*world.get::<Velocity>(a).unwrap(), Velocity(10.0));
    assert_eq!(*world.get::<Tag>(c).unwrap(), Tag(7));
    assert_eq!(
        world.get::<Velocity>(b).unwrap_err().kind(),
        EcsErrorKind::MissingComponent
    );
    assert_eq!(
        world.get::<Tag>(a).unwrap_err().kind(),
        EcsErrorKind::MissingComponent
    );

    // Insert moves `b` to the (Position, Velocity) table; replacing keeps it.
    world.insert(b, Velocity(20.0)).unwrap();
    world.insert(b, (Velocity(21.0), Tag(1))).unwrap();
    assert_eq!(*world.get::<Velocity>(b).unwrap(), Velocity(21.0));
    assert_eq!(*world.get::<Position>(b).unwrap(), Position(2.0));
    assert!(world.contains::<Tag>(b).unwrap());

    world.get_mut::<Position>(a).unwrap().0 = 1.5;
    world.get_mut::<Tag>(c).unwrap().0 = 8;
    assert_eq!(*world.get::<Tag>(c).unwrap(), Tag(8));

    // Remove moves `a` back; missing types are ignored.
    world.remove::<(Velocity, Tag)>(a).unwrap();
    assert!(!world.contains::<Velocity>(a).unwrap());
    assert_eq!(*world.get::<Position>(a).unwrap(), Position(1.5));

    world.despawn(b).unwrap();
    assert!(!world.is_alive(b));
    assert!(!world.contains::<Tag>(b).unwrap());
    assert_eq!(world.len(), 2);
    let mut seen = positions(&world);
    seen.sort_by_key(|(entity, _)| *entity);
    assert_eq!(seen, vec![(a, 1.5), (c, 3.0)]);
}

#[test]
#[cfg(test)]
fn stale_entities_are_rejected_and_generations_reused() {
    let mut world = World::new();
    let old = world.spawn(Position(1.0)).unwrap();
    world.despawn(old).unwrap();

    for result in [
        world.get::<Position>(old).map(|_| ()),
        world.get_mut::<Position>(old).map(|_| ()),
        world.insert(old, Velocity(1.0)),
        world.remove::<Position>(old),
        world.despawn(old),
    ] {
        assert_eq!(result.unwrap_err().kind(), EcsErrorKind::StaleEntity);
    }
    assert!(!world.contains::<Position>(old).unwrap());

    let new = world.spawn(Position(2.0)).unwrap();
    assert_eq!(new.index(), old.index(), "freed slot is reused");
    assert_eq!(new.generation(), old.generation() + 1);
    assert_eq!(
        world.get::<Position>(old).unwrap_err().kind(),
        EcsErrorKind::StaleEntity
    );
    assert_eq!(*world.get::<Position>(new).unwrap(), Position(2.0));

    // Forged ids never resolve.
    let forged = Entity::from_bits(u64::MAX);
    assert!(!world.is_alive(forged));
    assert_eq!(
        world.despawn(forged).unwrap_err().kind(),
        EcsErrorKind::StaleEntity
    );
}

#[test]
#[cfg(test)]
fn despawn_swap_keeps_moved_entity_addressable() {
    let mut world = World::new();
    let entities: Vec<Entity> = (0..5)
        .map(|i| world.spawn((Position(i as f32), Velocity(0.0))).unwrap())
        .collect();
    // Despawning the first row swaps the last row into it.
    world.despawn(entities[0]).unwrap();
    world.remove::<Velocity>(entities[1]).unwrap();
    for (i, &entity) in entities.iter().enumerate().skip(1) {
        assert_eq!(*world.get::<Position>(entity).unwrap(), Position(i as f32));
    }
    assert!(world.contains::<Velocity>(entities[4]).unwrap());
    assert!(!world.contains::<Velocity>(entities[1]).unwrap());
}

#[test]
#[cfg(test)]
fn duplicate_components_in_a_bundle_are_rejected() {
    let mut world = World::new();
    let err = world.spawn((Position(1.0), Position(2.0))).unwrap_err();
    assert_eq!(err.kind(), EcsErrorKind::DuplicateComponent);
    assert_eq!(err.code(), "ECS-0006");
    assert!(world.is_empty());
}

#[test]
#[cfg(test)]
fn query_aliasing_is_rejected_at_creation() {
    let world = World::new();
    for kind in [
        world
            .query::<(&mut Position, &Position)>()
            .err()
            .map(|e| e.kind()),
        world
            .query::<(&Position, &mut Position)>()
            .err()
            .map(|e| e.kind()),
        world
            .query::<(&mut Tag, (Entity, &mut Tag))>()
            .err()
            .map(|e| e.kind()),
    ] {
        assert_eq!(kind, Some(EcsErrorKind::QueryAliasing));
    }
    assert!(world.query::<(&Position, &Position)>().is_ok());
    assert!(world.query::<(&mut Position, &mut Velocity)>().is_ok());
    // A filter reading the written component is fine: filters run first.
    assert!(
        world
            .query_filtered::<&mut Position, Changed<Position>>()
            .is_ok()
    );
}

#[test]
#[cfg(test)]
fn conflicting_live_borrows_fail_instead_of_aliasing() {
    let mut world = World::new();
    let a = world.spawn((Position(1.0), Tag(1))).unwrap();
    world.spawn((Position(2.0), Tag(2))).unwrap();

    let writer = world.query::<&mut Position>().unwrap();
    let reader = world.query::<&Position>().unwrap();
    let mut inner_errors = Vec::new();
    writer
        .for_each(|_| {
            inner_errors.push(reader.count().unwrap_err().kind());
            inner_errors.push(world.get::<Position>(a).unwrap_err().kind());
        })
        .unwrap();
    assert_eq!(inner_errors, vec![EcsErrorKind::BorrowConflict; 4]);

    // Sparse sets too.
    let tags = world.query::<&mut Tag>().unwrap();
    let mut sparse_errors = Vec::new();
    tags.for_each(|_| sparse_errors.push(world.contains::<Tag>(a).unwrap_err().kind()))
        .unwrap();
    assert_eq!(sparse_errors, vec![EcsErrorKind::BorrowConflict; 2]);

    // Two readers coexist.
    let mut nested = 0;
    reader
        .for_each(|_| nested += reader.count().unwrap())
        .unwrap();
    assert_eq!(nested, 4);
}

#[test]
#[cfg(test)]
fn queries_combine_table_and_sparse_components_with_filters() {
    let mut world = World::new();
    let a = world.spawn((Position(1.0), Velocity(1.0))).unwrap();
    let b = world.spawn((Position(2.0), Tag(2))).unwrap();
    let c = world.spawn((Position(3.0), Velocity(3.0), Tag(3))).unwrap();
    let d = world.spawn(Velocity(4.0)).unwrap();

    let collect = |entities: &mut Vec<Entity>| {
        entities.sort();
        entities.clone()
    };

    let mut with_tag = Vec::new();
    world
        .query::<(Entity, &Position, &Tag)>()
        .unwrap()
        .for_each(|(entity, _, _)| with_tag.push(entity))
        .unwrap();
    assert_eq!(collect(&mut with_tag), vec![b, c]);

    let mut filtered = Vec::new();
    world
        .query_filtered::<Entity, (With<Velocity>, Without<Tag>)>()
        .unwrap()
        .for_each(|entity| filtered.push(entity))
        .unwrap();
    assert_eq!(collect(&mut filtered), vec![a, d]);

    let mut tagged_no_velocity = Vec::new();
    world
        .query_filtered::<Entity, (With<Tag>, Without<Velocity>)>()
        .unwrap()
        .for_each(|entity| tagged_no_velocity.push(entity))
        .unwrap();
    assert_eq!(tagged_no_velocity, vec![b]);

    // Writes through `Mut` are visible afterwards.
    world
        .query::<(&mut Position, &Velocity)>()
        .unwrap()
        .for_each(|(mut position, velocity)| position.0 += velocity.0)
        .unwrap();
    assert_eq!(*world.get::<Position>(c).unwrap(), Position(6.0));
    assert_eq!(*world.get::<Position>(b).unwrap(), Position(2.0));

    // Single-entity access.
    let query = world.query::<(&Position, &Tag)>().unwrap();
    assert_eq!(query.get(c, |(p, t)| (p.0, t.0)).unwrap(), (6.0, 3));
    assert_eq!(
        query.get(a, |_| ()).unwrap_err().kind(),
        EcsErrorKind::MissingComponent
    );
    assert_eq!(world.query::<&Tag>().unwrap().count().unwrap(), 2);
}

#[test]
#[cfg(test)]
fn change_detection_tracks_added_and_mutated_components() {
    let mut world = World::new();
    let a = world.spawn(Position(1.0)).unwrap();
    let b = world.spawn(Position(2.0)).unwrap();
    let c = world.spawn(Tag(0)).unwrap();
    let baseline = world.change_tick();
    world.increment_change_tick();

    let changed = |world: &World| {
        let mut out = Vec::new();
        world
            .query_filtered::<Entity, Changed<Position>>()
            .unwrap()
            .since(baseline)
            .for_each(|entity| out.push(entity))
            .unwrap();
        out
    };
    assert!(changed(&world).is_empty());

    // Reading through `Mut` without writing does not mark a change.
    world
        .query::<&mut Position>()
        .unwrap()
        .for_each(|position: Mut<'_, Position>| {
            let _ = position.0;
        })
        .unwrap();
    assert!(changed(&world).is_empty());

    world
        .query::<(Entity, &mut Position)>()
        .unwrap()
        .for_each(|(entity, mut position)| {
            if entity == b {
                position.0 = 20.0;
            }
        })
        .unwrap();
    assert_eq!(changed(&world), vec![b]);

    world.get_mut::<Position>(a).unwrap().0 = 10.0;
    let mut both = changed(&world);
    both.sort();
    assert_eq!(both, vec![a, b]);

    // `Added` ignores mutation; sparse sets track ticks too.
    let d = world.spawn(Position(4.0)).unwrap();
    world.get_mut::<Tag>(c).unwrap().0 = 1;
    let mut added = Vec::new();
    world
        .query_filtered::<Entity, Added<Position>>()
        .unwrap()
        .since(baseline)
        .for_each(|entity| added.push(entity))
        .unwrap();
    assert_eq!(added, vec![d]);
    let tag_changed = world
        .query_filtered::<Entity, Changed<Tag>>()
        .unwrap()
        .since(baseline)
        .count()
        .unwrap();
    assert_eq!(tag_changed, 1);
}

#[test]
#[cfg(test)]
fn commands_defer_structural_changes_and_allow_despawn_during_iteration() {
    let mut world = World::new();
    for i in 0..6 {
        world.spawn((Position(i as f32), Velocity(0.0))).unwrap();
    }
    let mut commands = Commands::new();
    world
        .query::<(Entity, &Position)>()
        .unwrap()
        .for_each(|(entity, position)| {
            if position.0 as i32 % 2 == 0 {
                commands.despawn(entity);
            } else {
                commands.remove::<Velocity>(entity);
            }
        })
        .unwrap();
    let spawned = commands.spawn(&world, (Position(100.0), Tag(9))).unwrap();
    assert_eq!(world.len(), 6, "nothing applied before the sync point");
    assert!(!world.is_alive(spawned));

    commands.apply(&mut world).unwrap();
    assert!(commands.is_empty());
    assert_eq!(world.len(), 4);
    assert_eq!(*world.get::<Tag>(spawned).unwrap(), Tag(9));
    assert_eq!(world.query::<&Velocity>().unwrap().count().unwrap(), 0);

    // A command on an entity despawned by an earlier command fails; the rest
    // still run and the first error is reported.
    let target = world.spawn(Position(0.0)).unwrap();
    commands.despawn(target);
    commands.insert(target, Velocity(1.0));
    let later = commands.spawn(&world, Position(7.0)).unwrap();
    let err = commands.apply(&mut world).unwrap_err();
    assert_eq!(err.kind(), EcsErrorKind::StaleEntity);
    assert!(world.is_alive(later));

    // Buffers are bound to the world they reserved entities in.
    let mut other = World::new();
    commands.spawn(&world, Position(1.0)).unwrap();
    assert_eq!(
        commands.apply(&mut other).unwrap_err().kind(),
        EcsErrorKind::WorldMismatch
    );
    assert_eq!(
        commands.spawn(&other, Position(1.0)).unwrap_err().kind(),
        EcsErrorKind::WorldMismatch
    );
}

#[test]
#[cfg(test)]
fn entity_limit_bounds_spawns_and_reservations() {
    let mut world = World::new();
    world.set_entity_limit(2);
    let a = world.spawn(Position(0.0)).unwrap();
    let mut commands = Commands::new();
    commands.spawn(&world, Position(1.0)).unwrap();
    assert_eq!(
        commands.spawn(&world, Position(2.0)).unwrap_err().kind(),
        EcsErrorKind::EntityLimit
    );
    assert_eq!(
        world.spawn(Position(2.0)).unwrap_err().kind(),
        EcsErrorKind::EntityLimit
    );
    commands.apply(&mut world).unwrap();
    assert_eq!(world.len(), 2);
    world.despawn(a).unwrap();
    assert!(world.spawn(Position(3.0)).is_ok());
}

#[test]
#[cfg(test)]
fn resources_are_stored_and_borrow_checked() {
    let mut world = World::new();
    assert_eq!(
        world.resource::<Gravity>().unwrap_err().kind(),
        EcsErrorKind::MissingResource
    );
    assert!(world.insert_resource(Gravity(9.8)).is_none());
    assert_eq!(world.insert_resource(Gravity(9.81)), Some(Gravity(9.8)));
    {
        let mut gravity = world.resource_mut::<Gravity>().unwrap();
        gravity.0 = 1.6;
        assert_eq!(
            world.resource::<Gravity>().unwrap_err().kind(),
            EcsErrorKind::BorrowConflict
        );
    }
    assert_eq!(*world.resource::<Gravity>().unwrap(), Gravity(1.6));
    assert_eq!(world.remove_resource::<Gravity>(), Some(Gravity(1.6)));
    assert!(!world.contains_resource::<Gravity>());
}

#[test]
#[cfg(test)]
fn iteration_order_is_deterministic_across_worlds() {
    let build = || {
        let mut world = World::new();
        let mut entities = Vec::new();
        for i in 0..20_u8 {
            let entity = match i % 3 {
                0 => world
                    .spawn((Position(f32::from(i)), Velocity(0.0)))
                    .unwrap(),
                1 => world.spawn((Position(f32::from(i)), Tag(i))).unwrap(),
                _ => world.spawn(Position(f32::from(i))).unwrap(),
            };
            entities.push(entity);
        }
        for entity in entities.iter().step_by(4) {
            world.despawn(*entity).unwrap();
        }
        world.insert(entities[5], Velocity(5.0)).unwrap();
        positions(&world)
    };
    assert_eq!(build(), build());
}

#[test]
#[cfg(test)]
fn error_report_names_code_location_and_detail() {
    let mut world = World::new();
    let entity = world.spawn(Position(0.0)).unwrap();
    world.despawn(entity).unwrap();
    let err = world.despawn(entity).unwrap_err();
    let line = line!() - 1;
    let report = err.to_string();
    let expected = format!(
        "error[ECS-0001]: entity is not alive in this world\n  --> {}:{line}:21\n   = detail: Entity(0v0)",
        file!()
    );
    assert!(report.starts_with(&expected), "report was:\n{report}");
}
