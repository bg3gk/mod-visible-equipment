//! Offline invariants. Captured IDs are data, not a claim that a game frame
//! was rendered. See docs/belt.md for the source of the test fixtures.
use super::*;
use crate::{
    api,
    settings::uuid,
    visibility::{Scene, evaluate_scene},
};
use std::collections::HashSet;

fn part(slot: usize, family: &str, key: &str, bone: i32) -> Piece {
    Piece {
        slot,
        key: key.into(),
        family: family.into(),
        bounds: Bounds {
            lo: Vec3::new(-0.04, -0.05, -0.65),
            hi: Vec3::new(0.04, 0.05, 0.65),
        },
        b: Binding {
            pair: Mount::fixture(bone),
            scale: 1.,
            shield: key == "Shield",
            ..Binding::default()
        },
        ..Piece::default()
    }
}

fn mannequin(rig: &str) -> Body {
    let mut b = Body::default();
    b.rig = rig.into();
    b.scale = 1.;
    b.front = Vec3::Z;
    for (key, x, y) in [
        ("Upper_L", 0.21, 1.5),
        ("Upper_R", -0.21, 1.5),
        ("Lower_L", 0.2, 1.1),
        ("Lower_R", -0.2, 1.1),
        ("Hip_L", 0.23, 1.),
        ("Hip_R", -0.23, 1.),
        ("Shield", 0., 1.25),
        ("Ranged", 0., 1.25),
    ] {
        if let Some(p) = DB.plane(rig, key) {
            b.set_bone(
                &format!("Dummy_Sheath_{key}"),
                p.index(),
                Pose {
                    position: Vec3::new(x, y, 0.),
                    rotation: Quat::IDENTITY,
                },
            )
        }
    }
    b
}
#[test]
fn corrections_compose_in_the_original_bone_frame_and_reset_on_every_pass() {
    use ve_placement::placement::Correction;
    let base = Pose {
        position: Vec3::new(-0.03, 0.06, 0.12),
        rotation: Quat::from_rotation_y(0.8),
    };
    let scale = 1.4;
    let x = Quat::from_rotation_x(0.13);
    let z = Quat::from_rotation_z(-0.16);
    let first = Correction {
        apply: 1,
        offset: [0., 0., 0.005],
        rotation: (x * 3.).to_array(),
        scale: 1.2,
    };
    let second = Correction {
        apply: 1,
        offset: [0.01, 0., 0.],
        rotation: (z * -2.).to_array(),
        scale: 0.9,
    };
    let expected = base.rotation * x * z;
    for _ in 0..10 {
        let (pose, size) = api::resolve(base, scale, &[first, Correction::SKIP, second]);
        assert!(
            pose.position
                .abs_diff_eq(base.position + Vec3::new(0.01, 0., 0.005), 1e-7)
        );
        assert!(pose.rotation.is_normalized());
        for axis in Vec3::AXES {
            assert!((pose.rotation * axis).abs_diff_eq(expected * axis, 1e-6));
        }
        assert!((size - scale * 1.08).abs() < 1e-6);
    }
    for idle in [&[Correction::SKIP][..], &[]] {
        assert_eq!(api::resolve(base, scale, idle), (base, scale));
    }
}

#[test]
fn correction_limits_apply_to_the_whole_pose_relative_to_the_original() {
    use ve_placement::placement::Correction;
    let base = Pose::default();
    let apply = |proposals: &[Correction]| api::resolve(base, 2., proposals);
    let first = Correction {
        apply: 1,
        offset: [0.03, 0., 0.],
        rotation: Quat::from_rotation_x(8f32.to_radians()).to_array(),
        scale: 0.8,
    };
    let next = Correction {
        apply: 1,
        offset: [0., 0.02, 0.],
        rotation: Quat::from_rotation_x(3f32.to_radians()).to_array(),
        scale: 1.1,
    };
    let accepted = apply(&[first]);
    let both = apply(&[first, next]);
    assert_ne!(accepted, (base, 2.));
    assert_ne!(accepted, both);
    for invalid in [
        Correction { apply: 2, ..next },
        Correction {
            offset: [0., 0.041, 0.],
            ..next
        },
        Correction {
            offset: [0., 0., f32::INFINITY],
            ..next
        },
        Correction {
            rotation: [0.; 4],
            ..next
        },
        Correction {
            rotation: [0., f32::NAN, 0., 1.],
            ..next
        },
        Correction {
            rotation: first.rotation,
            ..next
        },
        Correction {
            scale: 0.93,
            ..next
        },
        Correction {
            scale: f32::NEG_INFINITY,
            ..next
        },
    ] {
        assert_eq!(apply(&[first, invalid]), accepted, "{invalid:?}");
        assert_eq!(apply(&[first, invalid, next]), both, "{invalid:?}");
    }
    for scale in [0.75, 1.25] {
        let limit = Correction {
            apply: 1,
            offset: [0., 0., 0.05],
            rotation: Quat::from_rotation_z(15f32.to_radians()).to_array(),
            scale,
        };
        let (pose, size) = apply(&[limit]);
        assert_eq!(size, 2. * scale);
        assert_eq!(pose.position, Vec3::Z * 0.05);
        assert!(
            pose.rotation
                .abs_diff_eq(Quat::from_array(limit.rotation), 1e-6)
        );
    }
}

#[test]
fn the_shield_uses_the_adjusted_ranged_layer_once_per_fit() {
    use ve_placement::placement::Correction;
    let mut body = Body::default();
    body.scale = 1.;
    body.set_bone("Dummy_Sheath_Shield", 0, Pose::default());
    let pass = |proposal: Correction| {
        let mut pieces = [
            part(1, "Shield", "Shield", 0),
            part(2, "Shortbow", "Ranged", 0),
            part(0, "Sword", "Upper_R", 0),
        ];
        for piece in &mut pieces {
            let half = Vec3::new(0.018, 0.012, 0.096);
            piece.bounds = Bounds {
                lo: -half,
                hi: half,
            };
        }
        let mut order = Vec::new();
        prepare_layers(&mut pieces, &body, Pose::default(), |p| {
            order.push(p.slot);
            if p.slot == 2 {
                (p.b.mount, p.b.scale) = api::resolve(p.b.mount, p.b.scale, &[proposal]);
            }
        });
        assert_eq!(order, [0, 2, 1]);
        prepare_neighbours(&mut pieces, &body, |_| panic!("duplicate correction"));
        pieces.map(|p| p.b.plane.unwrap().position.z)
    };
    let neutral = pass(Correction::SKIP);
    assert!(neutral[0] > neutral[1] && neutral[1] > neutral[2]);
    let moved = Correction {
        apply: 1,
        offset: [0., 0., 0.005],
        ..Correction::SKIP
    };
    for _ in 0..10 {
        let placed = pass(moved);
        assert_eq!(placed[2], neutral[2]);
        assert!((placed[1] - neutral[1] - 0.005).abs() < 1e-6);
        assert!((placed[0] - neutral[0] - 0.005).abs() < 1e-6);
    }
    let sideways = pass(Correction {
        offset: [0.045, 0., 0.],
        ..moved
    });
    assert!(sideways[0] < neutral[0]);
    let enlarged = pass(Correction {
        offset: [0.; 3],
        scale: 1.25,
        ..moved
    });
    assert!(enlarged[0] > neutral[0]);
    let tilted = pass(Correction {
        offset: [0.; 3],
        rotation: Quat::from_rotation_x(0.15).to_array(),
        ..moved
    });
    assert!(tilted[0] > neutral[0]);
    assert_eq!(
        pass(Correction {
            scale: 1.26,
            ..moved
        }),
        neutral
    );
    assert_eq!(pass(Correction::SKIP), neutral);
}

#[test]
fn shield_correction_precedes_hand_crossbow_clearance() {
    use ve_placement::placement::Correction;
    let mut body = Body::default();
    body.scale = 1.;
    body.set_bone("Dummy_Sheath_Shield", 0, Pose::default());
    let mut shield = part(1, "Shield", "Shield", 0);
    let half = Vec3::new(0.04, 0.04, 0.01);
    shield.bounds = Bounds {
        lo: -half,
        hi: half,
    };
    let x = Vec3::X * 0.02;
    let y = Vec3::Y * 0.02;
    let z = Vec3::Z * 0.04;
    let mesh = [
        [z - x - y, z + x - y, z + x + y],
        [z - x - y, z + x + y, z - x + y],
    ];
    let hi = x + y + z;
    let bow = ve_fit::back::Contact {
        index: 1,
        scale: 1.,
        source: Pose::default(),
        bounds: Bounds { lo: -hi, hi },
        normal: Vec3::Z,
        mesh: Some(&mesh),
    };
    // The bow comes first in discovery order. A late correction would leave
    // both the solver and the cache key looking at the unshifted shield.
    let mut pieces = [
        part(3, "HandCrossbow", "Ranged", 1),
        shield,
        part(2, "HandCrossbow", "Ranged", 2),
    ];
    let mut check = |offset: f32| {
        let (hands, nearby, key) = prepare_neighbours(&mut pieces, &body, |p| {
            assert!(p.b.shield);
            (p.b.mount, p.b.scale) = api::resolve(
                Pose::default(),
                1.,
                &[Correction {
                    apply: 1,
                    offset: [0., 0., offset],
                    ..Correction::SKIP
                }],
            );
        });
        assert_eq!((hands, nearby.len()), (2, 1));
        let clearance = [-0.01, 0.01].map(|x| {
            bow.clears(
                Pose::default(),
                Pose {
                    position: Vec3::X * x,
                    ..Pose::default()
                },
                1.,
                &nearby,
                || true,
            )
        });
        (clearance, key.finish())
    };
    let before = check(0.);
    let shifted = check(0.04);
    assert_eq!(before.0, [true, true]);
    assert_eq!(shifted.0, [false, false]);
    assert_ne!(before.1, shifted.1);
    assert_eq!(before, check(0.));
}

#[test]
fn retries_use_only_the_uncorrected_contact_for_the_same_mesh_and_neighbours() {
    use ve_placement::placement::Correction;
    let contact = Hip {
        confirmed: Some(Pose::default()),
        pending: true,
        revision: 7,
        neighbours: 8,
        generation: Some(9),
    };
    assert!(contact.previous(false, 7, 8, Some(9)).is_none());
    assert!(contact.previous(true, 8, 8, Some(9)).is_none());
    assert!(contact.previous(true, 7, 9, Some(9)).is_none());
    assert!(contact.previous(true, 7, 8, Some(10)).is_none());
    assert!(contact.previous(true, 7, 8, None).is_some());
    let mut retained = contact;
    for _ in 0..10 {
        let base = retained.previous(true, 7, 8, Some(9)).unwrap();
        retained.confirmed = Some(base);
        let (pose, scale) = api::resolve(
            base,
            1.,
            &[Correction {
                apply: 1,
                offset: [0., 0., 0.005],
                ..Correction::SKIP
            }],
        );
        assert_eq!(pose.position, Vec3::Z * 0.005);
        assert_eq!(scale, 1.);
    }
}

#[test]
fn profile_amp_matrix() {
    let mut rigs = HashSet::new();
    let mut count = 0;
    let groups: Vec<_> = include_str!("fixtures/amp.csv")
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<_> = line.split(',').collect();
            assert!(uuid(fields[2]) && uuid(fields[3]));
            let (class, rest) = fields[0].split_once('-').unwrap();
            if class == "Object" {
                return None;
            }
            let (family, _) = rest.rsplit_once('-').unwrap();
            let slot = if family == "Shield" {
                1
            } else if family.ends_with("bow") || family == "AMP_LaserCannon" {
                2
            } else {
                0
            };
            Some((slot, family, fields[3]))
        })
        .collect();
    assert_eq!(groups.len(), 36);
    for line in include_str!("../../assets/profiles/planes.csv")
        .lines()
        .skip(1)
    {
        let fields: Vec<_> = line.split(',').collect();
        let (rig, key) = (fields[0], fields[1]);
        assert!(uuid(rig));
        let b = mannequin(rig);
        let profile = DB.plane(rig, key).unwrap();
        rigs.insert(rig);
        assert!((0..2048).contains(&profile.index()));
        for &(slot, family, resource) in &groups {
            let mut item = part(slot, family, key, profile.index());
            item.resource = resource.into();
            for crowded in [false, true] {
                let mut o = Occupancy::default();
                if crowded {
                    let companion = part(0, "Longsword", key, profile.index());
                    companion.observe(&b, &mut o);
                    o.shield = true;
                }
                item.observe(&b, &mut o);
                let (index, t) = item.mount(&b, &o);
                assert!(b.pose(index).is_some(), "{rig}/{key}/{family}");
                assert!(
                    t.position.is_finite() && t.rotation.is_normalized(),
                    "{rig}/{key}/{family}"
                );
                count += 1;
            }
        }
    }
    assert_eq!(rigs.len(), 97);
    assert_eq!(count, 54144);
    eprintln!(
        "planes=752 rigs={} categories={} mounting calculations={count}",
        rigs.len(),
        groups.len()
    );
}
#[test]
fn measured_hip_and_spine_tables() {
    for (name, rows, expected) in [
        ("hip", include_str!("../../assets/profiles/hips.csv"), 80),
        (
            "spine",
            include_str!("../../assets/profiles/spine.csv"),
            400,
        ),
    ] {
        let mut count = 0;
        for line in rows.lines().skip(1) {
            let f: Vec<_> = line.split(',').collect();
            let p = if name == "hip" {
                DB.hip(f[0], f[1])
            } else {
                DB.spine(f[0], f[1])
            }
            .unwrap();
            assert_eq!(p.index(), f[2].parse::<i32>().unwrap());
            assert!((0..2048).contains(&p.index()));
            for col in if name == "hip" {
                &[3usize, 7][..]
            } else {
                &[4usize][..]
            } {
                assert!(
                    p.rotation(*col).is_some_and(Quat::is_normalized),
                    "{name}: {line}"
                );
                assert!(p.vector(*col + 1).is_finite());
            }
            count += 1;
        }
        assert_eq!(count, expected);
    }
}
#[test]
fn paired_hip_offsets() {
    let b = mannequin("044ab023-7076-77e6-73c2-d0f26fca0776");
    for (slot, shield, target, offset) in [
        (2, true, 28, 0.16605),
        (3, true, 27, 0.16680),
        (3, false, 27, 0.19352),
    ] {
        let (bone, pose) = part(slot, "HandCrossbow", "Lower_R", 33).mount(
            &b,
            &Occupancy {
                shield,
                ..Default::default()
            },
        );
        assert_eq!(bone, target);
        assert!((pose.position.x - offset).abs() < 1e-5);
    }
}
#[test]
fn long_crossbows_keep_the_back_slot_without_a_sword() {
    let b = mannequin("044ab023-7076-77e6-73c2-d0f26fca0776");
    for family in ["LightCrossbow", "HeavyCrossbow"] {
        let piece = part(2, family, "Lower_R", 33);
        assert_eq!(piece.layer(), 1);
        assert!(piece.on_back());
        assert_eq!(piece.mount(&b, &Occupancy::default()).0, 33);
    }
}
#[test]
fn captured_staff_and_crossbow() {
    let mut body = mannequin("edda91cd-d2be-3296-087c-45477f36daaa");
    let measured = Quat::from_xyzw(-0.72218346, 0.23268743, -0.09245091, 0.64479476).normalize();
    for (name, index, position, rotation) in [
        (
            "Lower_R",
            32,
            Vec3::new(-0.0003362973, 1.1248833, 0.14865904),
            Quat::IDENTITY,
        ),
        (
            "Lower_L",
            33,
            Vec3::new(0.15165597, 1.1319522, 0.11424421),
            Quat::IDENTITY,
        ),
        (
            "Upper_R",
            39,
            Vec3::new(-0.014292404, 1.537032, 0.14696144),
            Quat::IDENTITY,
        ),
        (
            "Upper_L",
            40,
            Vec3::new(0.20046565, 1.5219858, 0.09044593),
            measured,
        ),
    ] {
        body.set_bone(
            &format!("Dummy_Sheath_{name}"),
            index,
            Pose { position, rotation },
        );
    }
    let mut o = Occupancy::default();
    part(0, "Quarterstaff", "Upper_L", 40).observe(&body, &mut o);
    let bow = part(2, "HeavyCrossbow", "Upper_L", 40);
    bow.observe(&body, &mut o);
    let (bone, pose) = bow.mount(&body, &o);
    assert_eq!(bone, 40);
    let expected = Vec3::new(-0.07146294, -0.01326367, -0.03242511);
    assert!(pose.position.distance(expected) < 1e-5, "{pose:?}");
}
#[test]
fn captured_roles() {
    let mut total = 0;
    let mut played = 0;
    let mut inactive = 0;
    for row in include_str!("fixtures/roles.csv").lines().skip(1) {
        let f: Vec<_> = row.split(',').collect();
        assert!(uuid(f[0]) && uuid(f[1]) && uuid(f[2]));
        let direct = f[3] == "1";
        let slots = f[5].parse::<u8>().unwrap();
        let samples = f[6].parse::<usize>().unwrap();
        let scene = Scene {
            view: if direct { View::Direct } else { View::Timeline },
            timeline_shows_weapons: slots != 0,
            visible_native_weapon: slots != 0,
            verified_speech: false,
            ..Scene::default()
        };
        let policy = evaluate_scene(&scene);
        assert!(policy.cinematic);
        assert_eq!(policy.permits_weapons, slots != 0);
        if direct {
            assert!(!policy.can_supplement)
        }
        if slots == 0 {
            inactive += samples
        } else if let Some(p) = DB.plane(f[2], "Ranged") {
            let b = mannequin(f[2]);
            let (_, m) = part(2, "Longbow", "Ranged", p.index()).mount(&b, &Occupancy::default());
            assert!(m.position.is_finite() && m.rotation.is_normalized());
            played += samples;
        }
        total += samples;
    }
    assert_eq!(total, 196);
    assert!(played > 0 && inactive > 0);
    eprintln!("Role samples={total}, active with known mount={played}, no visible part={inactive}");
}
