//! Model-based property test (ADR-0011 Risks, crate `AGENTS.md` Testing
//! Requirements): random spawn / despawn / insert / remove / mutate sequences,
//! direct and through command buffers, compared after every step against a
//! naive reference model (`BTreeMap<Entity, components>`), including stale
//! handles.

use std::collections::BTreeMap;

use proptest::prelude::*;
use spawn_ecs::{Commands, Component, EcsErrorKind, Entity, StorageType, With, Without, World};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct A(u32);
impl Component for A {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct B(u32);
impl Component for B {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct S(u32);
impl Component for S {
    const STORAGE: StorageType = StorageType::SparseSet;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Model {
    a: Option<u32>,
    b: Option<u32>,
    s: Option<u32>,
}

#[derive(Debug, Clone)]
enum Op {
    Spawn {
        a: Option<u32>,
        b: Option<u32>,
        s: Option<u32>,
    },
    Despawn(usize),
    InsertA(usize, u32),
    InsertBS(usize, u32),
    RemoveA(usize),
    RemoveBS(usize),
    MutateA(u32),
    DeferredDespawn(usize),
    DeferredSpawn(u32),
}

#[cfg(test)]
fn op() -> impl Strategy<Value = Op> {
    let value = 0..1000_u32;
    let handle = 0..64_usize;
    prop_oneof![
        (
            proptest::option::of(value.clone()),
            proptest::option::of(value.clone()),
            proptest::option::of(value.clone())
        )
            .prop_map(|(a, b, s)| Op::Spawn { a, b, s }),
        handle.clone().prop_map(Op::Despawn),
        (handle.clone(), value.clone()).prop_map(|(h, v)| Op::InsertA(h, v)),
        (handle.clone(), value.clone()).prop_map(|(h, v)| Op::InsertBS(h, v)),
        handle.clone().prop_map(Op::RemoveA),
        handle.clone().prop_map(Op::RemoveBS),
        value.clone().prop_map(Op::MutateA),
        handle.prop_map(Op::DeferredDespawn),
        value.prop_map(Op::DeferredSpawn),
    ]
}

#[cfg(test)]
fn spawn_bundle(world: &mut World, a: Option<u32>, b: Option<u32>, s: Option<u32>) -> Entity {
    let entity = world.spawn(()).unwrap();
    if let Some(a) = a {
        world.insert(entity, A(a)).unwrap();
    }
    match (b, s) {
        (Some(b), Some(s)) => world.insert(entity, (B(b), S(s))).unwrap(),
        (Some(b), None) => world.insert(entity, B(b)).unwrap(),
        (None, Some(s)) => world.insert(entity, S(s)).unwrap(),
        (None, None) => {}
    }
    entity
}

/// Applies `op` to the world and the model. `handles` keeps every entity ever
/// created, so stale handles are exercised too.
#[cfg(test)]
fn apply(
    world: &mut World,
    model: &mut BTreeMap<Entity, Model>,
    handles: &mut Vec<Entity>,
    op: &Op,
) {
    let pick = |handles: &Vec<Entity>, index: usize| {
        (!handles.is_empty()).then(|| handles[index % handles.len()])
    };
    let expect_alive = |model: &BTreeMap<Entity, Model>,
                        entity: Entity,
                        result: Result<(), spawn_ecs::EcsError>| {
        if model.contains_key(&entity) {
            result.unwrap();
        } else {
            assert_eq!(result.unwrap_err().kind(), EcsErrorKind::StaleEntity);
        }
    };
    match *op {
        Op::Spawn { a, b, s } => {
            let entity = spawn_bundle(world, a, b, s);
            assert!(
                !model.contains_key(&entity),
                "fresh entity aliases a live one"
            );
            model.insert(entity, Model { a, b, s });
            handles.push(entity);
        }
        Op::Despawn(index) => {
            if let Some(entity) = pick(handles, index) {
                expect_alive(model, entity, world.despawn(entity));
                model.remove(&entity);
            }
        }
        Op::InsertA(index, value) => {
            if let Some(entity) = pick(handles, index) {
                expect_alive(model, entity, world.insert(entity, A(value)));
                if let Some(entry) = model.get_mut(&entity) {
                    entry.a = Some(value);
                }
            }
        }
        Op::InsertBS(index, value) => {
            if let Some(entity) = pick(handles, index) {
                expect_alive(
                    model,
                    entity,
                    world.insert(entity, (B(value), S(value + 1))),
                );
                if let Some(entry) = model.get_mut(&entity) {
                    entry.b = Some(value);
                    entry.s = Some(value + 1);
                }
            }
        }
        Op::RemoveA(index) => {
            if let Some(entity) = pick(handles, index) {
                expect_alive(model, entity, world.remove::<A>(entity));
                if let Some(entry) = model.get_mut(&entity) {
                    entry.a = None;
                }
            }
        }
        Op::RemoveBS(index) => {
            if let Some(entity) = pick(handles, index) {
                expect_alive(model, entity, world.remove::<(B, S)>(entity));
                if let Some(entry) = model.get_mut(&entity) {
                    entry.b = None;
                    entry.s = None;
                }
            }
        }
        Op::MutateA(delta) => {
            world
                .query_filtered::<&mut A, With<B>>()
                .unwrap()
                .for_each(|mut a| a.0 = a.0.wrapping_add(delta))
                .unwrap();
            for entry in model.values_mut() {
                if entry.b.is_some()
                    && let Some(a) = entry.a.as_mut()
                {
                    *a = a.wrapping_add(delta);
                }
            }
        }
        Op::DeferredDespawn(index) => {
            // Despawn every entity with `S` above a threshold while iterating.
            let threshold = (index as u32) * 15;
            let mut commands = Commands::new();
            world
                .query::<(Entity, &S)>()
                .unwrap()
                .for_each(|(entity, s)| {
                    if s.0 > threshold {
                        commands.despawn(entity);
                    }
                })
                .unwrap();
            commands.apply(world).unwrap();
            model.retain(|_, entry| entry.s.is_none_or(|s| s <= threshold));
        }
        Op::DeferredSpawn(value) => {
            let mut commands = Commands::new();
            let entity = commands.spawn(world, (A(value), S(value))).unwrap();
            commands.apply(world).unwrap();
            model.insert(
                entity,
                Model {
                    a: Some(value),
                    b: None,
                    s: Some(value),
                },
            );
            handles.push(entity);
        }
    }
}

#[cfg(test)]
fn check(world: &World, model: &BTreeMap<Entity, Model>, handles: &[Entity]) {
    assert_eq!(world.len(), model.len());
    for &entity in handles {
        let expected = model.get(&entity);
        assert_eq!(world.is_alive(entity), expected.is_some(), "{entity:?}");
        let get_a = world.get::<A>(entity).ok().map(|a| a.0);
        let get_b = world.get::<B>(entity).ok().map(|b| b.0);
        let get_s = world.get::<S>(entity).ok().map(|s| s.0);
        let expected = expected.copied().unwrap_or_default();
        assert_eq!(
            (get_a, get_b, get_s),
            (expected.a, expected.b, expected.s),
            "{entity:?}"
        );
    }

    let mut all = Vec::new();
    world
        .query::<(Entity, &A, &S)>()
        .unwrap()
        .for_each(|(entity, a, s)| all.push((entity, a.0, s.0)))
        .unwrap();
    all.sort_unstable();
    let expected: Vec<(Entity, u32, u32)> = model
        .iter()
        .filter_map(|(&entity, m)| Some((entity, m.a?, m.s?)))
        .collect();
    assert_eq!(all, expected);

    let mut without = Vec::new();
    world
        .query_filtered::<Entity, (Without<A>, With<S>)>()
        .unwrap()
        .for_each(|entity| without.push(entity))
        .unwrap();
    without.sort_unstable();
    let expected: Vec<Entity> = model
        .iter()
        .filter(|(_, m)| m.a.is_none() && m.s.is_some())
        .map(|(&entity, _)| entity)
        .collect();
    assert_eq!(without, expected);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn world_matches_reference_model(ops in proptest::collection::vec(op(), 1..120)) {
        let mut world = World::new();
        let mut model = BTreeMap::new();
        let mut handles = Vec::new();
        for op in &ops {
            apply(&mut world, &mut model, &mut handles, op);
            check(&world, &model, &handles);
        }
    }
}
