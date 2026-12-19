use glam::{Mat4, Quat, Vec3};
use ve_fit::{
    Bounds, Pose,
    back::{Carrier, Contact, into_bone, into_plane},
    hip::{Obstacle, Projection, Search},
};

fn assert_pose(actual: Pose, expected: Pose) {
    assert!(
        actual.position.abs_diff_eq(expected.position, 1e-6),
        "{actual:?} vs {expected:?}"
    );
    assert!(actual.rotation.is_normalized());
    for axis in Vec3::AXES {
        assert!((actual.rotation * axis).abs_diff_eq(expected.rotation * axis, 1e-6));
    }
}

#[test]
fn bone_local_offsets_survive_the_scaled_back_plane() {
    let frame = Pose {
        position: Vec3::new(0.2, 1.1, -0.6),
        rotation: Quat::from_rotation_y(0.6),
    };
    let bone = Pose {
        position: Vec3::new(0.17, 1.26, -0.52),
        rotation: Quat::from_rotation_x(-0.8),
    };
    let original = Pose {
        position: Vec3::new(0.01, 0.025, 0.035),
        rotation: Quat::from_rotation_z(1.2),
    };
    for scale in [0.7, 1., 1.4] {
        let world = |pose: Pose| {
            Mat4::from_scale_rotation_translation(Vec3::splat(scale), pose.rotation, pose.position)
        };
        let base = into_plane(frame, bone, original, scale);
        for offset in [0.005, 0.04, 0.] {
            let mount = Pose {
                position: original.position + Vec3::Z * offset,
                ..original
            };
            let plane = into_plane(frame, bone, mount, scale);
            assert_pose(into_bone(frame, bone, plane, scale), mount);
            let transform =
                |pose: Pose| Mat4::from_rotation_translation(pose.rotation, pose.position);
            let from_bone = world(bone) * transform(mount);
            let from_frame = world(frame) * transform(plane);
            assert!(from_frame.abs_diff_eq(from_bone, 1e-6));
            let shift = world(frame).transform_vector3(plane.position - base.position);
            assert!(shift.abs_diff_eq(bone.rotation * Vec3::Z * (scale * offset), 1e-6));
        }
    }
}

// Two planar hip surfaces and two faces of each bow, 40 mm either side
// of its grip. Only the forward face reaches the shifted shield.
fn hips(root: Pose, scale: f32, shield: Vec3, obstructed: [bool; 2]) -> [Pose; 2] {
    let joint = |name: &str| {
        let (index, p) = match name {
            "Dummy_Sheath_Hip_L" => (1, Vec3::X * 0.17),
            "Dummy_Sheath_Hip_R" => (2, Vec3::NEG_X * 0.17),
            "Spine2_M" => (3, Vec3::Y * 0.3),
            _ => return None,
        };
        Some((
            index,
            Pose {
                position: root.position + root.rotation * (p * scale),
                rotation: root.rotation,
            },
        ))
    };
    let carrier = Carrier {
        scale,
        joint: &joint,
        surface: Some(&|p, normal, near, far| {
            let d = 0.16 * scale - (p - root.position).dot(normal);
            (near..=far).contains(&d).then_some(d)
        }),
    };
    let half = Vec3::new(0.22, 0.1, 0.01);
    let obstacle = Obstacle::from_mount(
        root,
        Pose {
            position: shield,
            ..Pose::default()
        },
        Pose::default(),
        Bounds {
            lo: -half,
            hi: half,
        },
        1.,
        scale,
    );
    let mut neighbours = vec![obstacle];
    let x = Vec3::X * 0.01;
    let y = Vec3::Y * 0.012;
    let z = Vec3::Z * 0.04;
    let mesh = [z, -z].map(|c| {
        [
            [c - x - y, c + x - y, c + x + y],
            [c - x - y, c + x + y, c - x + y],
        ]
    });
    let hi = x + y + z;
    ["Dummy_Sheath_Hip_L", "Dummy_Sheath_Hip_R"].map(|side| {
        let (index, parent) = joint(side).unwrap();
        let bow = Contact {
            index,
            scale: 1.,
            normal: root.rotation * Vec3::Z,
            source: Pose::default(),
            bounds: Bounds { lo: -hi, hi },
            mesh: Some(mesh.as_flattened()),
        };
        let left = index == 1;
        let fit = bow
            .hip(&carrier, parent, Pose::default(), left, &neighbours, || {
                true
            })
            .unwrap();
        assert!(fit.supports >= 2);
        assert!((fit.gap / scale - 0.0025).abs() < 1e-6);
        assert!(fit.overlap <= 0.006 * scale);
        let clears = |p| bow.clears(parent, p, scale, &neighbours, || true);
        assert!(clears(fit.pose));
        let neutral = Pose {
            // The inward face starts at the garment. Add the 2.5 mm gap.
            position: Vec3::X * if left { 0.0025 } else { -0.0025 },
            ..Pose::default()
        };
        let blocked = obstructed[usize::from(!left)];
        assert_eq!(clears(neutral), !blocked);
        if blocked {
            assert!(fit.pose.position.distance(neutral.position) > 0.005);
        } else {
            assert_pose(fit.pose, neutral);
        }
        neighbours.push(Obstacle::from_mount(
            parent, fit.pose, bow.source, bow.bounds, 1., scale,
        ));
        fit.pose
    })
}

#[test]
fn shield_offset_changes_only_obstructed_hips_and_both_return_to_neutral() {
    let moved = Pose {
        position: Vec3::new(0.13, 0.04, -0.2),
        rotation: Quat::from_rotation_y(0.42),
    };
    for scale in [0.8, 1., 1.3] {
        let neutral = hips(Pose::default(), scale, Vec3::ZERO, [false; 2]);
        hips(moved, scale, Vec3::Z * 0.04, [true; 2]);
        let restored = hips(moved, scale, Vec3::ZERO, [false; 2]);
        for (pose, baseline) in restored.into_iter().zip(neutral) {
            assert_pose(pose, baseline);
        }
        hips(moved, scale, Vec3::new(0.1, 0., 0.04), [true, false]);
    }
}

// An oblique slab covers every ordinary grip position. Its nearest measured
// face can be reached by moving both along and up the torso together.
struct Rim {
    root: Pose,
    scale: f32,
    mesh: Vec<[Vec3; 3]>,
    bounds: Bounds,
    obstacles: Vec<Obstacle>,
}
impl Rim {
    // An oblique grip either rests on one vertex or has two contacts
    // with too little travel left to reach the nearest shield face.
    fn wedge(left: bool, scale: f32, single: bool) -> Self {
        let (spread, grip, length, thickness) = if single {
            (0.028730291, 0., 0.20, 0.077)
        } else {
            (0.010165342, 0.070, 0.060, 0.107)
        };
        let mut fixture = Self::new(1., scale, thickness);
        let outward = if left { Vec3::X } else { Vec3::NEG_X };
        let base = outward * grip;
        let a = base + outward * spread + Vec3::Y * length;
        let b = base + outward * 0.05 + Vec3::Y * (length * 0.5) + Vec3::Z * 0.1;
        fixture.mesh = vec![[base, a, b]];
        fixture.bounds = Bounds {
            lo: base.min(a).min(b),
            hi: base.max(a).max(b),
        };
        fixture
    }

    // Two adjoining parts of a shield trap opposite sides of the stock.
    // A displacement that frees only one side drives the other deeper.
    fn stepped(sign: f32, scale: f32) -> Self {
        let mut fixture = Self::new(sign, scale, 0.04);
        let mut faces = Vec::new();
        for (lo, hi, ends) in [
            (-0.4, -0.1675, [-0.008, 0.04]),
            (-0.1675, 0.1675, [-0.075, 0.008]),
            (0.1675, 0.4, [-0.008, 0.04]),
        ] {
            for y in ends {
                let a = Vec3::new(lo, y, -0.4);
                let b = Vec3::new(hi, y, -0.4);
                let z = Vec3::Z * 0.8;
                faces.extend([[a, b, b + z], [a, b + z, a + z]]);
            }
        }
        fixture.obstacles[0] = Obstacle::from_mount(
            fixture.root,
            Pose {
                position: Vec3::ZERO,
                rotation: Quat::from_rotation_x(sign * std::f32::consts::FRAC_PI_4),
            },
            Pose::default(),
            Bounds {
                lo: Vec3::new(-0.4, -0.075, -0.4),
                hi: Vec3::new(0.4, 0.04, 0.4),
            },
            1.,
            scale,
        )
        .with_mesh(Some(std::sync::Arc::new(faces)), true);
        fixture
    }

    fn new(sign: f32, scale: f32, thickness: f32) -> Self {
        let root = Pose {
            position: Vec3::new(-0.25, 0.7, 0.15),
            rotation: Quat::from_rotation_y(0.6),
        };
        let axis = (Vec3::Y + sign * Vec3::Z).normalize();
        let half = Vec3::new(0.4, thickness, 0.4);
        let mut faces = Vec::new();
        for side in [-1., 1.] {
            let c = Vec3::Y * side * half.y;
            let x = Vec3::X * half.x;
            let z = Vec3::Z * half.z;
            faces.extend([
                [c - x - z, c + x - z, c + x + z],
                [c - x - z, c + x + z, c - x + z],
            ]);
        }
        let shield = Obstacle::from_mount(
            root,
            Pose {
                position: -axis * 0.04,
                // Present both faces as the nearest exit in mirrored trials.
                rotation: Quat::from_rotation_arc(Vec3::NEG_Y, axis * sign),
            },
            Pose::default(),
            Bounds {
                lo: -half,
                hi: half,
            },
            1.,
            scale,
        )
        .with_mesh(Some(std::sync::Arc::new(faces)), true);
        let half = Vec3::splat(0.005);
        let mut mesh = Vec::new();
        for side in [-1., 1.] {
            let c = Vec3::Z * side * half.z;
            let x = Vec3::X * half.x;
            let y = Vec3::Y * half.y;
            mesh.extend([
                [c - x - y, c + x - y, c + x + y],
                [c - x - y, c + x + y, c - x + y],
            ]);
        }
        Self {
            root,
            scale,
            mesh,
            bounds: Bounds {
                lo: -half,
                hi: half,
            },
            obstacles: vec![shield],
        }
    }

    // A ridge along one edge presents a thicker section only after a
    // transverse slide. Both surfaces belong to the same shield.
    fn ridge(cutout: bool, depth: f32, end: f32) -> Self {
        let mut fixture = Self::new(1., 1., 0.077);
        let mut faces = Vec::new();
        let width = if cutout { 0.5675 } else { 0.8 };
        let edge = -0.077 - depth;
        for (y, x, z, width, length) in [
            (-0.077, -0.4, -0.4, width, 0.8),
            (0.077, -0.4, -0.4, width, 0.8),
            (edge, 0.1675, -0.4, 0.2325, 0.4 + end),
            (0.077, 0.1675, -0.4, 0.2325, 0.4 + end),
        ] {
            let a = Vec3::new(x, y, z);
            let u = Vec3::X * width;
            let v = Vec3::Z * length;
            faces.extend([[a, a + u, a + u + v], [a, a + u + v, a + v]]);
        }
        let axis = (Vec3::Y + Vec3::Z).normalize();
        fixture.obstacles[0] = Obstacle::from_mount(
            fixture.root,
            Pose {
                position: -axis * 0.04,
                rotation: Quat::from_rotation_arc(Vec3::NEG_Y, axis),
            },
            Pose::default(),
            Bounds {
                lo: Vec3::new(-0.4, edge, -0.4),
                hi: Vec3::new(0.4, 0.077, 0.4),
            },
            1.,
            1.,
        )
        .with_mesh(Some(std::sync::Arc::new(faces)), true);
        fixture
    }

    fn solve(&self, left: bool, stop: usize, measured: bool) -> (Option<ve_fit::hip::Fit>, usize) {
        self.inspect(left, stop, measured, |_| {})
    }

    fn inspect(
        &self,
        left: bool,
        stop: usize,
        measured: bool,
        inspect: impl FnOnce(&Search),
    ) -> (Option<ve_fit::hip::Fit>, usize) {
        let root = self.root;
        let scale = self.scale;
        let joint = |key: &str| {
            let position = match key {
                "Hip_L" => Vec3::X * 0.17,
                "Hip_R" => Vec3::NEG_X * 0.17,
                "Spine2_M" => Vec3::Y * 0.30,
                _ => return None,
            };
            Some((
                0,
                Pose {
                    position: root.position + root.rotation * (position * scale),
                    rotation: root.rotation,
                },
            ))
        };
        let calls = std::cell::Cell::new(0);
        let available = || calls.get() < stop;
        let carrier = Carrier {
            scale,
            joint: &joint,
            surface: Some(&|p, normal, near, far| {
                calls.set(calls.get() + 1);
                let distance = 0.16 * scale - (p - root.position).dot(normal);
                (near..=far).contains(&distance).then_some(distance)
            }),
        };
        let bow = Contact {
            index: 0,
            scale: 1.,
            normal: root.rotation * Vec3::Z,
            source: Pose::default(),
            bounds: self.bounds,
            mesh: Some(&self.mesh),
        };
        let parent = joint(if left { "Hip_L" } else { "Hip_R" }).unwrap().1;
        let fit = if measured {
            bow.hip_with_overlaps(
                &carrier,
                parent,
                Pose::default(),
                left,
                &self.obstacles,
                available,
            )
            .map(|(fit, search)| {
                assert_eq!(
                    fit.overlap,
                    search.maxima.iter().copied().fold(0., f32::max)
                );
                inspect(&search);
                fit
            })
        } else {
            bow.hip(
                &carrier,
                parent,
                Pose::default(),
                left,
                &self.obstacles,
                available,
            )
        };
        (fit, calls.get())
    }
}
fn same_fit(a: ve_fit::hip::Fit, b: ve_fit::hip::Fit) {
    assert_eq!(a.pose, b.pose);
    assert_eq!(
        (a.overlap, a.gap, a.supports),
        (b.overlap, b.gap, b.supports)
    );
}
const ORDINARY_RAYS: usize = 19 * 4;

#[test]
fn a_transverse_slide_can_change_the_limiting_probe_on_one_shield() {
    let fixture = Rim::ridge(false, 0.026, -0.006);
    let (fit, rays) = fixture.inspect(true, usize::MAX, true, |search| {
        let p = search.prediction.as_ref().unwrap();
        let Projection::Crowded(hit) = search.projections[0] else {
            panic!("{search:?}")
        };
        let w = p.witnesses[0].unwrap();
        let old = w.before.unwrap();
        assert_eq!(hit.obstacle, search.ordinary.obstacle);
        assert_ne!(w.probe, p.probe);
        assert!(w.transverse > 0.02);
        assert!((w.lift - w.predicted_lift).abs() < 1e-6);
        assert!((w.axial - w.predicted_axial).abs() < 1e-6);
        // The original cross section predicts a clear stock. The ridge
        // moves only the front face forward by its full 26 mm thickness.
        assert!(old[0] - w.predicted_axial < 0.);
        assert!((w.after[0] + w.axial - old[0] - 0.026).abs() < 1e-6);
        assert!((w.after[1] + w.axial - old[1]).abs() < 1e-6);
        assert!((w.after[0] - hit.overlap).abs() < 1e-6);
        assert!(hit.overlap > 0.006);
    });
    let (live, queries) = fixture.solve(true, usize::MAX, false);
    same_fit(fit.unwrap(), live.unwrap());
    assert_eq!(rays, queries);
}

#[test]
fn entering_the_ridge_from_an_empty_corner_has_no_prior_interval() {
    let fixture = Rim::ridge(true, 0.026, -0.006);
    let (fit, rays) = fixture.inspect(true, usize::MAX, true, |search| {
        let p = search.prediction.as_ref().unwrap();
        let w = p.witnesses[0].unwrap();
        assert!(matches!(search.projections[0], Projection::Crowded(_)));
        assert!(w.before.is_none());
        assert!(p.blocked.iter().all(|&(id, _, _)| id != w.probe));
        assert!(w.after[0] > 0.006 && w.after[1] < -0.006);
    });
    let (live, queries) = fixture.solve(true, usize::MAX, false);
    same_fit(fit.unwrap(), live.unwrap());
    assert_eq!(rays, queries);
}

#[test]
fn a_new_section_corrects_the_second_attempt_without_another_pass() {
    // A ridge enters the measured section only on the first slide.
    // The new limiting point starts one stock width ahead, projected
    // onto the 45-degree face. Choose the depth for a 9.068142 mm residual.
    for cutout in [false, true] {
        let depth = 0.009068142 + 0.010 * std::f32::consts::FRAC_1_SQRT_2;
        let fixture = Rim::ridge(cutout, depth, -0.008);
        let (fit, rays) = fixture.inspect(true, usize::MAX, true, |search| {
            assert!(
                matches!(search.projections[0], Projection::Crowded(_)),
                "{search:?}"
            );
            assert!(
                matches!(search.projections[1], Projection::Accepted(_)),
                "{search:?}"
            );
            let first = search.prediction.as_ref().unwrap().witnesses[0].unwrap();
            assert!((first.after[0] - 0.009068142).abs() < 1e-6);
            assert_eq!(first.before.is_none(), cutout);
        });
        let fit = fit.unwrap();
        assert!(fit.overlap <= 0.006 && fit.supports >= 2);
        assert_eq!(rays, ORDINARY_RAYS + 8);
        let (live, queries) = fixture.solve(true, usize::MAX, false);
        same_fit(fit, live.unwrap());
        assert_eq!(rays, queries);
        let ordinary = fixture.solve(true, ORDINARY_RAYS + 1, false).0.unwrap();
        same_fit(ordinary, fixture.solve(true, rays, false).0.unwrap());
        assert!(fixture.solve(true, rays, true).0.is_none());
        // Extending the ridge by 2 mm brings a different stock point
        // into conflict on the second slide. A fresh check must veto it.
        let wider = Rim::ridge(cutout, depth, -0.006);
        let (fit, rays) = wider.inspect(true, usize::MAX, true, |search| {
            let witnesses = search.prediction.as_ref().unwrap().witnesses;
            assert_ne!(witnesses[0].unwrap().probe, witnesses[1].unwrap().probe);
            assert!(matches!(search.projections[1], Projection::Crowded(_)));
        });
        assert!(rays <= ORDINARY_RAYS + 16);
        let ordinary = wider.solve(true, ORDINARY_RAYS + 1, false).0.unwrap();
        same_fit(ordinary, fit.unwrap());
    }
}

#[test]
fn coupled_rotation_requires_real_garment_and_shield_clearance() {
    for supports in [1, 2] {
        for scale in [0.8, 1., 1.3] {
            for left in [false, true] {
                let fixture = Rim::wedge(left, scale, supports == 1);
                let (fit, rays) = fixture.inspect(left, usize::MAX, true, |search| {
                    assert_eq!(search.ordinary.supports, supports, "{search:?}");
                    assert!(search.ordinary.overlap > 0.006 * scale);
                    assert!(
                        search
                            .projections
                            .iter()
                            .zip(search.joint)
                            .any(|(p, joint)| joint && matches!(p, Projection::Accepted(_))),
                        "{search:?}"
                    );
                });
                let fit = fit.unwrap();
                assert!(fit.supports >= 2 && fit.overlap <= 0.006 * scale);
                assert!((fit.gap - 0.0025 * scale).abs() < 1e-6);
                assert!((20 * 3..=23 * 3).contains(&rays));
                let (live, calls) = fixture.solve(left, usize::MAX, false);
                same_fit(live.unwrap(), fit);
                assert_eq!(calls, rays);
                let ordinary = fixture.solve(left, 19 * 3 + 1, false).0.unwrap();
                same_fit(ordinary, fixture.solve(left, rays, false).0.unwrap());
                assert!(fixture.solve(left, rays, true).0.is_none());
            }
        }
    }
}

#[test]
fn a_second_obstacle_can_reject_the_predicted_pair_of_contacts() {
    for left in [false, true] {
        let mut fixture = Rim::wedge(left, 1., true);
        // A narrow strip at the exit is clear at the ordinary pose.
        let mut strip = Rim::new(1., 1., 0.014).obstacles.pop().unwrap();
        strip.centre += fixture.root.rotation * (Vec3::Y + Vec3::Z).normalize() * 0.081;
        fixture.obstacles.push(strip);
        let ordinary = fixture.solve(left, 19 * 3 + 1, false).0.unwrap();
        let (fit, rays) = fixture.inspect(left, usize::MAX, true, |search| {
            assert_eq!(search.ordinary.obstacle, Some(0));
            let input = search.prediction.as_ref().unwrap();
            for (i, projection) in search.projections.iter().enumerate() {
                if matches!(projection, Projection::Crowded(hit) if hit.obstacle == Some(1)) {
                    assert!(input.witnesses[i].is_none());
                }
            }
            assert!(
                search
                    .projections
                    .iter()
                    .zip(search.joint)
                    .any(|(p, joint)| {
                        joint && matches!(p, Projection::Crowded(hit) if hit.obstacle == Some(1))
                    }),
                "{search:?}"
            );
        });
        same_fit(ordinary, fit.unwrap());
        assert!(rays <= 23 * 3);
    }
}

#[test]
fn clothing_probes_alone_do_not_authorize_refinement_or_replay() {
    let mut fixture = Rim::new(1., 1., 0.077);
    for p in fixture.mesh.iter_mut().flatten() {
        p.x = 0.;
    }
    fixture.bounds.lo.x = 0.;
    fixture.bounds.hi.x = 0.;
    for left in [false, true] {
        let (fit, count) = fixture.solve(left, usize::MAX, false);
        assert_eq!(count, ORDINARY_RAYS);
        assert!(fit.unwrap().overlap > 0.006);
        assert!(fixture.solve(left, usize::MAX, true).0.is_none());
    }
}

#[test]
fn different_stock_points_can_limit_each_direction_on_the_same_shield() {
    for sign in [-1., 1.] {
        for scale in [0.8, 1., 1.3] {
            for left in [false, true] {
                let fixture = Rim::stepped(sign, scale);
                let (partial, count) = fixture.solve(left, ORDINARY_RAYS + 1, false);
                let incumbent = partial.unwrap();
                assert_eq!(count, ORDINARY_RAYS + 1);
                assert!(incumbent.overlap > 0.006 * scale);
                let (fit, rays) = fixture.inspect(left, usize::MAX, true, |search| {
                    let [near, far] = search.exits.unwrap();
                    assert!(near.abs() > 2. * search.ordinary.overlap, "{search:?}");
                    assert!(near.abs() < far.abs() && near * far < 0.);
                    assert!(
                        matches!(search.projections[0], Projection::Accepted(_)),
                        "{search:?}"
                    );
                });
                let fit = fit.unwrap();
                assert_eq!(rays, ORDINARY_RAYS + 4);
                assert!(fit.overlap <= 0.006 * scale);
                assert!((fit.gap - 0.0025 * scale).abs() < 1e-6 && fit.supports >= 2);
                let (live, calls) = fixture.solve(left, usize::MAX, false);
                same_fit(live.unwrap(), fit);
                assert_eq!(calls, rays);
                same_fit(incumbent, fixture.solve(left, rays, false).0.unwrap());
                assert!(fixture.solve(left, rays, true).0.is_none());
            }
        }
    }
}

#[test]
fn both_hips_find_the_near_face_and_recheck_the_garment() {
    for scale in [0.8, 1., 1.3] {
        for sign in [-1., 1.] {
            let fixture = Rim::new(sign, scale, 0.077);
            for left in [false, true] {
                let (partial, rays) = fixture.solve(left, ORDINARY_RAYS + 1, false);
                assert_eq!(rays, ORDINARY_RAYS + 1);
                let partial = partial.unwrap();
                assert!(partial.overlap > 0.006 * scale);
                let (complete, rays) = fixture.solve(left, usize::MAX, false);
                let complete = complete.unwrap();
                assert!((ORDINARY_RAYS + 4..=ORDINARY_RAYS + 16).contains(&rays));
                assert!(
                    complete.overlap <= 0.006 * scale,
                    "{scale} {sign} {left}: {complete:?}"
                );
                assert!(complete.supports >= 2);
                assert!((complete.gap / scale - 0.0025).abs() < 1e-6);
                assert!(complete.pose.position.z * sign > 0.);
                assert!(complete.pose.position.y > 0.);
                assert!(complete.pose.position.z.abs() <= 0.04801);
                assert!(complete.pose.position.y <= 0.03001);
                let (measured, queries) = fixture.inspect(left, usize::MAX, true, |search| {
                    assert!(search.ordinary_index < 19);
                    assert_eq!(search.ordinary.obstacle, Some(0));
                    assert_eq!(search.ordinary.overlap, partial.overlap);
                    assert_eq!(search.ordinary.supports, partial.supports);
                    let [near, far] = search.exits.unwrap();
                    assert!(near.abs() <= far.abs() && near * far < 0.);
                    assert!((near.abs() - partial.overlap).abs() < 1e-5);
                    let position = search
                        .projections
                        .iter()
                        .position(|p| matches!(p, Projection::Accepted(_)))
                        .unwrap();
                    let Projection::Accepted(hit) = search.projections[position] else {
                        unreachable!()
                    };
                    assert_eq!(hit.overlap, complete.overlap);
                    assert_eq!(hit.supports, complete.supports);
                    assert!(hit.second_delta <= 0.015 * scale);
                    assert!(
                        search.projections[position + 1..]
                            .iter()
                            .all(|p| matches!(p, Projection::NotTried))
                    );
                });
                same_fit(complete, measured.unwrap());
                assert_eq!(queries, rays);
                same_fit(partial, fixture.solve(left, rays, false).0.unwrap());
                assert!(fixture.solve(left, rays, true).0.is_none());
            }
        }
    }
}

#[test]
fn an_unreachable_face_keeps_the_complete_crowded_solution() {
    for left in [false, true] {
        let fixture = Rim::new(1., 1., 0.2);
        let incumbent = fixture.solve(left, ORDINARY_RAYS + 1, false).0.unwrap();
        assert!(incumbent.overlap > 0.006);
        let (full, rays) = fixture.inspect(left, usize::MAX, true, |search| {
            assert!(search.exits.is_some());
            assert!(
                search
                    .projections
                    .iter()
                    .any(|p| matches!(p, Projection::Crowded(hit) if hit.overlap > 0.006))
            );
            assert!(
                !search
                    .projections
                    .iter()
                    .any(|p| matches!(p, Projection::Accepted(_) | Projection::NotTried))
            );
        });
        assert_eq!(rays, fixture.solve(left, usize::MAX, false).1);
        assert!(rays <= ORDINARY_RAYS + 16);
        same_fit(incumbent, full.unwrap());
        let mut normal = Rim::new(1., 1., 0.2);
        normal.obstacles[0].centre += Vec3::Y;
        let (normal, rays) = normal.solve(left, usize::MAX, true);
        assert!(rays <= 11 * 4);
        let neutral = normal.unwrap();
        assert_eq!(neutral.overlap, 0.);
        assert!(neutral.pose.position.y.abs() < 1e-5 && neutral.pose.position.z.abs() < 1e-5);
    }
}

#[test]
fn another_mesh_can_block_the_exit_and_a_box_cannot_propose_one() {
    for left in [false, true] {
        let mut fixture = Rim::new(1., 1., 0.077);
        let mut opposite = Rim::new(1., 1., 0.077).obstacles.pop().unwrap();
        // The second face begins where the first candidate would exit.
        opposite.centre += fixture.root.rotation * (Vec3::Y + Vec3::Z).normalize() * 0.12;
        fixture.obstacles.push(opposite);
        let incumbent = fixture.solve(left, ORDINARY_RAYS + 1, false).0.unwrap();
        let (fit, rays) = fixture.solve(left, usize::MAX, true);
        assert!(rays > ORDINARY_RAYS);
        assert!(incumbent.overlap > 0.006);
        same_fit(incumbent, fit.unwrap());

        // An incomplete second obstacle cannot be ignored merely because
        // its box penalty is smaller than the measured shield overlap.
        let mut partial = Rim::stepped(1., 1.);
        let shield = partial.obstacles.remove(0);
        let mut fallback = Obstacle::default();
        fallback.centre = partial.root.position
            + partial.root.rotation * Vec3::X * if left { 0.1675 } else { -0.1675 };
        fallback.rotation = partial.root.rotation;
        fallback.half = Vec3::new(0.010, 0.3, 0.3);
        partial.obstacles.push(fallback);
        partial.obstacles.push(shield);
        let (blocked, count) = partial.solve(left, usize::MAX, false);
        assert_eq!(count, ORDINARY_RAYS);
        assert!(blocked.unwrap().overlap > 0.006);
        assert!(partial.solve(left, usize::MAX, true).0.is_none());

        let mut missing = Rim::new(1., 1., 0.077);
        let obstacle = missing.obstacles.pop().unwrap().with_mesh(None, true);
        missing.obstacles.push(obstacle);
        let (boxed, rays) = missing.solve(left, usize::MAX, false);
        assert_eq!(rays, ORDINARY_RAYS);
        assert!(boxed.unwrap().overlap > 0.006);
        assert!(missing.solve(left, usize::MAX, true).0.is_none());
    }
}

#[test]
#[ignore = "release timing of a planar garment and synthetic repeated bow triangles"]
fn measured_hip_search_cost() {
    use std::{hint::black_box, time::Instant};
    for (name, mut fixture, points) in [
        ("flat", Rim::new(1., 1., 0.077), 4),
        ("stepped", Rim::stepped(1., 1.), 4),
        (
            "ridge",
            Rim::ridge(
                true,
                0.009068142 + 0.010 * std::f32::consts::FRAC_1_SQRT_2,
                -0.008,
            ),
            4,
        ),
        ("one-support", Rim::wedge(true, 1., true), 3),
        ("two-supports", Rim::wedge(true, 1., false), 3),
    ] {
        fixture.mesh = fixture.mesh.iter().copied().cycle().take(1650).collect();
        let (_, rays) = fixture.solve(true, usize::MAX, false);
        assert!(rays <= 23 * points);
        let sample = |stop, measured| {
            let begin = Instant::now();
            let mut last = None;
            for _ in 0..100 {
                last = black_box(fixture.solve(true, stop, measured).0);
            }
            let micros = begin.elapsed().as_secs_f64() * 10000.;
            (micros, last.unwrap().overlap * 1000.)
        };
        sample(usize::MAX, false);
        sample(usize::MAX, true);
        // Stop just after the ordinary candidates to retain their exact winner.
        for i in 0..5 {
            let mut records = [19 * points + 1, usize::MAX];
            records.rotate_left(i % 2);
            let mut measurements = records.map(|stop| sample(stop, false));
            measurements.rotate_left(i % 2);
            let [(fixed, prior), (full, next)] = measurements;
            let (replay, observed) = sample(usize::MAX, true);
            assert_eq!(next, observed);
            assert!(prior > 6. && next <= 6.);
            eprintln!(
                "{name} pair={i} rays={rays} fixed_us={fixed:.2} full_us={full:.2} replay_us={replay:.2} fixed_mm={prior:.3} full_mm={next:.3}"
            );
        }
    }
}
