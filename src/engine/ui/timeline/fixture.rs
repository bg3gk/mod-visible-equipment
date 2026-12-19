//! A local directory and native-width cast. No game image or player profile.
use super::*;

fn rows<K, V, const N: usize>(
    keys: &mut [K; N],
    values: &mut [V; N],
    links: &mut [i32; N],
) -> Table<K, V> {
    Table {
        heads: Fixed {
            data: links.as_mut_ptr(),
            capacity: 1,
            padding: 0,
        },
        keys: Array {
            data: keys.as_mut_ptr(),
            count: N as u32,
            capacity: N as u32,
        },
        values: Fixed {
            data: values.as_mut_ptr(),
            capacity: N as u32,
            padding: 0,
        },
        links: Array {
            data: links.as_mut_ptr(),
            count: N as u32,
            capacity: N as u32,
        },
    }
}

#[repr(C)]
struct Scene {
    prefix: [u8; 0xa8],
    instance: Guid,
    data: [u8; 0x170],
    cast: Cast,
}
const _: () = assert!(std::mem::offset_of!(Scene, cast) == 0x228);

fn setup(test: impl FnOnce(&Scenes, &[Role<ActorData>; 8], &mut Scene)) {
    let instance = Guid { data: [99; 16] };
    let mut roles = std::array::from_fn(|i| Guid {
        data: [1 + i as u8; 16],
    });
    let mut actors: [_; 8] = std::array::from_fn(|i| 100 + i as Handle);
    let proposals = std::array::from_fn(|i| Role {
        actor: actors[i],
        key: ActorData {
            role: roles[i],
            instance,
        },
        origin: Origin::Owner(20 + i as Handle),
    });
    let mut links = [-1; 8];
    let mut scene = Scene {
        prefix: [0; 0xa8],
        instance,
        data: [0; 0x170],
        cast: rows(&mut roles, &mut actors, &mut links),
    };
    let mut instances = [instance];
    let mut addresses = [&raw mut scene as usize];
    let mut chain = [-1];
    let directory = rows(&mut instances, &mut addresses, &mut chain);
    test(&directory, &proposals, &mut scene)
}

#[test]
fn only_a_confirmed_missing_preview_can_be_a_direct_actor() {
    use ComponentState::*;
    for state in [None, Some(Expired), Some(Present(0))] {
        assert_eq!(preview(state, 0xd0, false), None);
        assert_eq!(preview(state, 0xd0, true), None);
    }
    assert_eq!(preview(Some(Absent), 0xd0, false), Some(0));
    assert_eq!(preview(Some(Absent), 0xd0, true), None);
    let loaded = Some(Present(123));
    for (fallback, width) in [(false, 0xac), (true, 0xc1)] {
        assert_eq!(preview(loaded, width - 1, fallback), None);
        assert_eq!(preview(loaded, width, fallback), Some(123));
    }
}

#[test]
fn a_gap_needs_absent_actor_data_on_two_current_entities() {
    use ComponentState::*;
    for state in [None, Some(Expired), Some(Present(123))] {
        assert_eq!(registration_owner(1, |_| state, || unreachable!()), None);
        assert_eq!(
            registration_owner(1, |h| if h == 1 { Some(Absent) } else { state }, || 2),
            None
        );
    }
    for h in [0, 1, NULL_HANDLE] {
        assert_eq!(registration_owner(1, |_| Some(Absent), || h), None);
    }
    assert_eq!(registration_owner(1, |_| Some(Absent), || 2), Some(2));
}

#[test]
fn retaining_a_role_requires_this_pass_and_the_full_displayed_generation() {
    let mut ui = State::default();
    let id = actor::Identity {
        world: 4,
        owner: 10,
        root: actor::Part {
            handle: 100,
            model: 1,
            rig: 2,
            bones: 3,
            ..Default::default()
        },
    };
    ui.roles.insert(
        100,
        Record {
            owner: 10,
            view: View::Timeline,
            seen: true,
            root: Some(id),
            ..Record::default()
        },
    );
    assert!(ui.has_role(View::Timeline, id));
    assert!(!ui.has_role(View::Direct, id));
    assert!(!ui.has_role(View::Timeline, actor::Identity { world: 5, ..id }));
    assert!(!ui.has_role(View::Timeline, actor::Identity { owner: 11, ..id }));
    for root in id.root.successors() {
        assert!(!ui.has_role(View::Timeline, actor::Identity { root, ..id }));
    }
    ui.roles.get_mut(&100).unwrap().seen = false;
    assert!(!ui.has_role(View::Timeline, id));
}

#[test]
fn an_unavailable_directory_revokes_the_view_without_claiming_the_actor_is_gone() {
    let mut ui = State::default();
    let mut live = Live::default();
    let mut equipment = equipment::State::default();
    for (actor, view, owner) in [
        (100, View::Timeline, 10),
        (101, View::World, 11),
        (102, View::Timeline, 12),
    ] {
        ui.roles.insert(
            actor,
            Record {
                owner: 10,
                view: View::Timeline,
                seen: true,
                ..Record::default()
            },
        );
        let mut subject = Subject {
            owner,
            ..Subject::default()
        };
        subject.scene.view = view;
        live.subjects.insert(actor, subject);
    }
    ui.timeline(World::default(), &mut live, &mut equipment);
    assert!(!live.subjects.contains_key(&100));
    assert_eq!(live.subjects[&101].scene.view, View::World);
    assert_eq!(live.subjects[&102].owner, 12);
    assert!(ui.roles.is_empty());
}

#[test]
fn reacquire_the_cast_after_another_wardrobe_moves_or_redirects_a_role() {
    setup(|directory, proposals, scene| {
        let first = proposals[0];
        assert_eq!(first.key.locate(directory, true).unwrap().1, first.actor);
        let mut keys = [first.key.role, proposals[1].key.role];
        let mut values = [first.actor, first.actor];
        let mut links = [-1; 2];
        scene.cast = rows(&mut keys, &mut values, &mut links);
        assert!(first.key.locate(directory, true).is_none());
        assert_eq!(first.key.locate(directory, false).unwrap().1, first.actor);
        let second = proposals[1];
        assert_ne!(second.key.locate(directory, false).unwrap().1, second.actor);
        scene.instance = Guid::default();
        assert!(first.key.locate(directory, false).is_none());
        std::hint::black_box(scene);
    });
}

#[test]
#[ignore = "release timing for eight cast rows, excluding the ECS and wardrobe"]
fn cast_selection_timings() {
    use std::{hint::black_box, time::Instant};
    const N: usize = 2048;
    setup(|directory, proposals, _scene| {
        let mut roster = Roster::default();
        let mut measure = |checked: bool| {
            let start = Instant::now();
            for _ in 0..N {
                roster.clear();
                for &candidate in black_box(proposals) {
                    let (_, h) = candidate.key.locate(black_box(directory), false).unwrap();
                    if checked {
                        roster.offer(Role {
                            actor: h,
                            ..candidate
                        });
                    } else {
                        black_box(h);
                    }
                }
                if checked {
                    for row in roster.selected() {
                        let (_, h) = row.key.locate(black_box(directory), false).unwrap();
                        assert_eq!(row.actor, h);
                    }
                }
            }
            start.elapsed().as_secs_f64() * 1e6 / N as f64
        };
        measure(false);
        measure(true);
        for pair in 0..5 {
            let first = measure(pair % 2 != 0);
            let second = measure(pair % 2 == 0);
            let (single, checked) = if pair % 2 == 0 {
                (first, second)
            } else {
                (second, first)
            };
            println!(
                "cast samples={N} roles=8 pair={pair} lookup_us={single:.3} select_recheck_us={checked:.3} delta_us={:.3}",
                checked - single
            );
        }
    })
}
