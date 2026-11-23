//! Scheduler tests (ADR-0011 §5–§7, `SPN-INV-046`, `SPN-INV-047`): explicit
//! and stable order, ordering validation, conflict batches, declared-access
//! enforcement, change detection between systems, and command application
//! at sync points in system order.

use std::cell::RefCell;
use std::rc::Rc;

use spawn_ecs::{
    Changed, Component, EcsError, EcsErrorKind, Entity, Resource, Schedule, SystemDescriptor, World,
};

#[derive(Debug, Clone, Copy, PartialEq)]
struct Position(f32);
impl Component for Position {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Velocity(f32);
impl Component for Velocity {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Spawned(u32);
impl Component for Spawned {}

#[derive(Debug, Default)]
struct Log(Vec<&'static str>);
impl Resource for Log {}

#[cfg(test)]
fn noop(name: &'static str) -> SystemDescriptor {
    SystemDescriptor::new(name, |_| Ok(()))
}

#[cfg(test)]
fn logging(name: &'static str) -> SystemDescriptor {
    SystemDescriptor::new(name, move |ctx| {
        ctx.resource_mut::<Log>()?.0.push(name);
        Ok(())
    })
    .writes_resource::<Log>()
}

#[test]
#[cfg(test)]
fn order_follows_stages_insertion_and_constraints() {
    let mut schedule = Schedule::new(&["first", "second"]).unwrap();
    schedule
        .add_system(logging("c").in_stage("second"))
        .unwrap();
    schedule.add_system(logging("a")).unwrap();
    schedule
        .add_system(logging("b").in_stage("first").before("a"))
        .unwrap();
    schedule
        .add_system(logging("d").in_stage("second").after("e"))
        .unwrap();
    schedule
        .add_system(logging("e").in_stage("second"))
        .unwrap();
    // Cross-stage constraint consistent with stage order is accepted.
    schedule
        .add_system(logging("f").in_stage("first").before("c"))
        .unwrap();

    let expected = vec!["b", "a", "f", "c", "e", "d"];
    assert_eq!(schedule.order().unwrap(), expected);

    let mut world = World::new();
    world.insert_resource(Log::default());
    schedule.run(&mut world).unwrap();
    schedule.run(&mut world).unwrap();
    let log = world.resource::<Log>().unwrap();
    let twice: Vec<&str> = expected.iter().chain(expected.iter()).copied().collect();
    assert_eq!(log.0, twice);
}

#[test]
#[cfg(test)]
fn invalid_schedules_are_rejected() {
    assert_eq!(
        Schedule::new(&[]).unwrap_err().kind(),
        EcsErrorKind::InvalidSchedule
    );
    assert_eq!(
        Schedule::new(&["a", "a"]).unwrap_err().kind(),
        EcsErrorKind::InvalidSchedule
    );

    let mut schedule = Schedule::new(&["update"]).unwrap();
    assert_eq!(
        schedule
            .add_system(noop("x").in_stage("missing"))
            .unwrap_err()
            .kind(),
        EcsErrorKind::InvalidSchedule
    );
    schedule.add_system(noop("x")).unwrap();
    assert_eq!(
        schedule.add_system(noop("x")).unwrap_err().kind(),
        EcsErrorKind::InvalidSchedule
    );

    let cases: [Vec<SystemDescriptor>; 4] = [
        vec![noop("a").before("ghost")],
        vec![noop("a").after("b"), noop("b").after("a")],
        vec![noop("a").before("a")],
        vec![
            noop("late").in_stage("late").before("early"),
            noop("early").in_stage("early"),
        ],
    ];
    for systems in cases {
        let mut schedule = Schedule::new(&["early", "late"]).unwrap();
        for system in systems {
            schedule.add_system(system).unwrap();
        }
        let err = schedule.build().unwrap_err();
        assert_eq!(err.kind(), EcsErrorKind::InvalidSchedule, "{err}");
        let mut world = World::new();
        assert_eq!(
            schedule.run(&mut world).unwrap_err().kind(),
            EcsErrorKind::InvalidSchedule
        );
    }
}

#[test]
#[cfg(test)]
fn parallel_batches_follow_the_conflict_graph() {
    let mut schedule = Schedule::new(&["update"]).unwrap();
    schedule
        .add_system(noop("read_pos_a").reads::<Position>())
        .unwrap();
    schedule
        .add_system(noop("read_pos_b").reads::<Position>())
        .unwrap();
    schedule
        .add_system(noop("write_vel").writes::<Velocity>())
        .unwrap();
    schedule
        .add_system(noop("write_pos").writes::<Position>())
        .unwrap();
    schedule
        .add_system(noop("read_vel").reads::<Velocity>())
        .unwrap();
    schedule
        .add_system(noop("ordered").after("read_vel"))
        .unwrap();
    assert_eq!(
        schedule.parallel_batches().unwrap(),
        vec![
            vec!["read_pos_a", "read_pos_b", "write_vel"],
            vec!["write_pos", "read_vel"],
            vec!["ordered"],
        ]
    );
}

#[test]
#[cfg(test)]
fn undeclared_access_is_rejected() {
    let mut world = World::new();
    world.spawn(Position(0.0)).unwrap();
    world.insert_resource(Log::default());

    let cases = [
        SystemDescriptor::new("writes_without_declaring", |ctx| {
            ctx.query::<&mut Position>()?.for_each(|_| ())
        })
        .reads::<Position>(),
        SystemDescriptor::new("filter_without_declaring", |ctx| {
            ctx.query_filtered::<Entity, Changed<Position>>()?
                .for_each(|_| ())
        }),
        SystemDescriptor::new("resource_without_declaring", |ctx| {
            ctx.resource::<Log>().map(|_| ())
        }),
        SystemDescriptor::new("resource_write_declared_read", |ctx| {
            ctx.resource_mut::<Log>().map(|_| ())
        })
        .reads_resource::<Log>(),
    ];
    for system in cases {
        let name = system.name();
        let mut schedule = Schedule::new(&["update"]).unwrap();
        schedule.add_system(system).unwrap();
        let err = schedule.run(&mut world).unwrap_err();
        assert_eq!(err.kind(), EcsErrorKind::SystemFailed);
        let report = err.to_string();
        assert!(report.contains(name), "{report}");
        assert!(report.contains("ECS-0005"), "{report}");
    }
}

#[test]
#[cfg(test)]
fn changed_filter_sees_other_systems_changes_since_last_run() {
    let mut world = World::new();
    let a = world.spawn((Position(0.0), Velocity(1.0))).unwrap();
    let b = world.spawn((Position(0.0), Velocity(0.0))).unwrap();
    let seen: Rc<RefCell<Vec<Vec<Entity>>>> = Rc::default();
    let seen_by_observer = Rc::clone(&seen);

    let mut schedule = Schedule::new(&["update"]).unwrap();
    schedule
        .add_system(
            SystemDescriptor::new("integrate", |ctx| {
                ctx.query::<(&mut Position, &Velocity)>()?
                    .for_each(|(mut position, velocity)| {
                        if velocity.0 != 0.0 {
                            position.0 += velocity.0;
                        }
                    })
            })
            .writes::<Position>()
            .reads::<Velocity>(),
        )
        .unwrap();
    schedule
        .add_system(
            SystemDescriptor::new("observe", move |ctx| {
                let mut changed = Vec::new();
                ctx.query_filtered::<Entity, Changed<Position>>()?
                    .for_each(|entity| changed.push(entity))?;
                changed.sort();
                seen_by_observer.borrow_mut().push(changed);
                Ok(())
            })
            .reads::<Position>(),
        )
        .unwrap();

    schedule.run(&mut world).unwrap();
    schedule.run(&mut world).unwrap();
    // Outside the schedule: still detected on the next run.
    world.get_mut::<Position>(b).unwrap().0 = 5.0;
    schedule.run(&mut world).unwrap();
    schedule.run(&mut world).unwrap();

    let mut first = vec![a, b];
    first.sort();
    let mut third = vec![a, b];
    third.sort();
    assert_eq!(
        *seen.borrow(),
        vec![first, vec![a], third, vec![a]],
        "first run sees spawns; later runs only `a` moved, plus the direct write to `b`"
    );
}

#[test]
#[cfg(test)]
fn commands_apply_at_sync_points_in_system_order() {
    let mut world = World::new();
    let mut schedule = Schedule::new(&["spawn", "count"]).unwrap();
    for (name, value) in [("spawn_one", 1_u32), ("spawn_two", 2), ("spawn_three", 3)] {
        schedule
            .add_system(
                SystemDescriptor::new(name, move |ctx| {
                    // Not visible to later systems of the same stage.
                    let before = ctx.query::<&Spawned>()?.count()?;
                    if before != 0 {
                        return Err(EcsError::new(EcsErrorKind::Internal)
                            .with_detail("commands leaked before the sync point"));
                    }
                    ctx.spawn(Spawned(value))?;
                    Ok(())
                })
                .in_stage("spawn")
                .reads::<Spawned>(),
            )
            .unwrap();
    }
    let counted = Rc::new(RefCell::new(Vec::new()));
    let counted_by_system = Rc::clone(&counted);
    schedule
        .add_system(
            SystemDescriptor::new("count", move |ctx| {
                let mut values = Vec::new();
                ctx.query::<&Spawned>()?
                    .for_each(|spawned| values.push(spawned.0))?;
                counted_by_system.borrow_mut().push(values);
                Ok(())
            })
            .in_stage("count")
            .reads::<Spawned>(),
        )
        .unwrap();

    schedule.run(&mut world).unwrap();
    assert_eq!(*counted.borrow(), vec![vec![1, 2, 3]]);
    assert_eq!(world.len(), 3);
}

#[test]
#[cfg(test)]
fn failing_system_stops_the_run_and_drops_its_stage_commands() {
    let mut world = World::new();
    let mut schedule = Schedule::new(&["update"]).unwrap();
    schedule
        .add_system(SystemDescriptor::new("spawner", |ctx| {
            ctx.spawn(Spawned(1))?;
            Ok(())
        }))
        .unwrap();
    schedule
        .add_system(SystemDescriptor::new("broken", |_| {
            Err(EcsError::new(EcsErrorKind::MissingResource).with_detail("config"))
        }))
        .unwrap();
    let err = schedule.run(&mut world).unwrap_err();
    assert_eq!(err.kind(), EcsErrorKind::SystemFailed);
    let report = err.to_string();
    assert!(report.contains("system `broken`"), "{report}");
    assert!(report.contains("caused by: error[ECS-0008]"), "{report}");
    // The reserved entity becomes live without components at the next
    // structural change, but the stage's spawn command was dropped.
    world.spawn(Position(0.0)).unwrap();
    assert_eq!(world.query::<&Spawned>().unwrap().count().unwrap(), 0);
}

#[test]
#[cfg(test)]
fn identical_schedules_produce_identical_worlds() {
    let run = || {
        let mut world = World::new();
        let mut schedule = Schedule::new(&["update"]).unwrap();
        schedule
            .add_system(
                SystemDescriptor::new("grow", |ctx| {
                    let mut parents = Vec::new();
                    ctx.query::<(Entity, &Spawned)>()?
                        .for_each(|(entity, spawned)| parents.push((entity, spawned.0)))?;
                    for (entity, value) in parents {
                        if value % 2 == 0 {
                            ctx.despawn(entity);
                        }
                        ctx.spawn(Spawned(value * 3 + 1))?;
                    }
                    Ok(())
                })
                .reads::<Spawned>(),
            )
            .unwrap();
        world.spawn(Spawned(1)).unwrap();
        for _ in 0..6 {
            schedule.run(&mut world).unwrap();
        }
        let mut snapshot = Vec::new();
        world
            .query::<(Entity, &Spawned)>()
            .unwrap()
            .for_each(|(entity, spawned)| snapshot.push((entity.to_bits(), spawned.0)))
            .unwrap();
        snapshot
    };
    let first = run();
    assert!(!first.is_empty());
    assert_eq!(first, run());
}
