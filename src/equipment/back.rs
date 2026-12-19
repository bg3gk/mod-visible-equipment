//! Animated torso coordinates. At fit time only, refine the four sheath
//! landmarks against clothing and fit layers in that single frame. Afterwards
//! follow the pose by composing transforms, without walking the meshes again.
use super::fit::{Body, Budget};
#[cfg(test)]
use crate::engine::Bounds;
use crate::engine::{Pose, actor::PoseSource};
#[cfg(test)]
use glam::{Quat, Vec3};
use ve_fit::back::{self, Carrier};
#[cfg(test)]
use ve_fit::{LANDMARKS, clear_spine};
pub(super) use ve_fit::{
    back::{Footprint, into_bone, into_plane, parallel},
    constrain,
};
#[derive(Clone, Copy)]
pub(super) struct Frame(back::Frame);
impl Frame {
    pub fn fit(b: &Body, budget: &Budget) -> Option<(Self, Pose)> {
        let input = Carrier {
            scale: b.scale,
            joint: &|key| b.bone(key),
            surface: if !b.bare() && budget.available() {
                Some(&|p, n, a, z| b.back_surface(p, n, a, z))
            } else {
                None
            },
        };
        back::Frame::fit(&input).map(|(frame, pose)| (Self(frame), pose))
    }
    pub fn pose(self, root: PoseSource<'_>) -> Option<Pose> {
        self.0.pose(root.scale(), |bone| root.bone(bone))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn load_in_stealth_and_follow_an_independent_bone() {
        let anchors = [
            Vec3::new(0.14, 0.25, 0.),
            Vec3::new(-0.14, 0.25, 0.),
            Vec3::new(0.10, -0.21, 0.),
            Vec3::new(-0.10, -0.21, 0.),
        ];
        for a in [0.99_f32, 0.67, 0., -0.2] {
            let transform = Pose {
                position: Vec3::new(22., 2., -5.),
                rotation: Quat::from_rotation_y(-0.3) * Quat::from_rotation_x(a),
            };
            let mut b = Body::default();
            b.scale = 0.86;
            for (i, name) in LANDMARKS.iter().enumerate() {
                b.set_bone(
                    name,
                    i as i32,
                    Pose {
                        position: transform.position + transform.rotation * anchors[i] * b.scale,
                        ..Pose::default()
                    },
                );
            }
            let (_, frame) = Frame::fit(&b, &Budget::new()).unwrap();
            let out = transform.rotation * Vec3::Z;
            for j in 0..3 {
                let parent = Pose {
                    position: frame.position + Vec3::new(0., 0.1, j as f32 * 0.09),
                    rotation: Quat::from_rotation_x(a * (j as f32 * 0.5) - 1.1),
                };
                let pose = Pose {
                    position: Vec3::Z * (0.012 * j as f32),
                    rotation: Quat::from_rotation_z(0.3 * j as f32) * Quat::from_rotation_x(-1.2),
                };
                let mut plane = into_plane(frame, parent, pose, b.scale);
                parallel(
                    &mut plane,
                    Pose::default(),
                    Bounds::default(),
                    j == 2,
                    false,
                );
                plane.position.z = 0.02 * j as f32;
                let mount = into_bone(frame, parent, plane, b.scale);
                let result =
                    parent.rotation * mount.rotation * if j == 2 { Vec3::NEG_Y } else { Vec3::Y };
                assert!(result.dot(out).abs() > 0.99999);
                let point = parent.position + parent.rotation * (mount.position * b.scale);
                assert!(
                    ((point - frame.position).dot(out) - 0.02 * j as f32 * b.scale).abs() < 1e-5
                );
            }
        }
    }
    #[test]
    fn shadowheart_keeps_chest_clear_on_a_cold_crouched_pose() {
        // Local offsets (metres) in the uncorrected sheath frame on
        // build 27290467. Each pose must work in isolation and in reverse.
        let standing = (
            Vec3::new(0.017, -0.157, -0.157),
            Vec3::new(-0.031, -0.096, 0.075),
        );
        let crouching = (
            Vec3::new(0.052, -0.088, -0.059),
            Vec3::new(-0.029, -0.127, 0.138),
        );
        for (spine, ranged) in [crouching, standing, crouching] {
            let frame = clear_spine(Pose::default(), spine, ranged, 1.);
            let depth = (frame.position - spine).z;
            assert!((0.13..0.16).contains(&depth));
            assert!(frame.position.z < 0.08);
            assert_eq!(frame.rotation, Quat::IDENTITY);
        }
    }
    #[test]
    fn a_custom_rig_can_keep_its_central_sheath() {
        let mut body = Body::default();
        body.scale = 1.;
        for (index, (name, point)) in [
            ("Shoulder_L", Vec3::new(0.12, 0.4, 0.)),
            ("Shoulder_R", Vec3::new(-0.12, 0.4, 0.)),
            ("Thigh_L", Vec3::new(0.08, 0., 0.)),
            ("Thigh_R", Vec3::new(-0.08, 0., 0.)),
            ("Dummy_Sheath_Ranged", Vec3::new(0., 0.25, 0.115)),
        ]
        .into_iter()
        .enumerate()
        {
            body.set_bone(
                name,
                index as i32,
                Pose {
                    position: point,
                    ..Pose::default()
                },
            );
        }
        let (_, frame) = Frame::fit(&body, &Budget::new()).unwrap();
        assert!((frame.position.z - 0.115).abs() < 1e-5);
        assert!((frame.rotation * Vec3::Z).dot(Vec3::Z) > 0.9999);
    }
    #[test]
    fn layers_overlap_only_where_their_projections_meet() {
        let bounds = Bounds {
            lo: Vec3::splat(-0.02),
            hi: Vec3::splat(0.02),
        };
        let make = |layer, x| {
            Footprint::new(
                Pose {
                    position: Vec3::X * x,
                    ..Pose::default()
                },
                Pose::default(),
                bounds,
                1.,
                layer,
                None,
            )
        };
        let m = make(0, 0.);
        let z = m.placement(&[]);
        let b = make(1, 0.);
        let mut layers = vec![(m, z)];
        let next = b.placement(&layers);
        assert!(next > z && next - z < 0.04);
        layers.push((b, next));
        let outer = make(2, 0.).placement(&layers);
        assert!(outer > next && outer - next < 0.04);
        assert_eq!(make(2, 0.5).placement(&layers), z);
    }
    #[test]
    fn a_scaled_overlap_uses_mesh_samples_relative_to_the_source_socket() {
        let origin = Vec3::new(0.24, -0.17, 0.35);
        let half = Vec3::splat(0.02);
        let bounds = Bounds {
            lo: origin - half,
            hi: origin + half,
        };
        let mut mesh = Vec::new();
        for sign in [-1., 1.] {
            let v = origin + Vec3::Z * (0.01 * sign);
            mesh.extend([[v, v + Vec3::X * 0.003, v + Vec3::Y * 0.003]; 8]);
        }
        let fit = |scale| {
            Footprint::new(
                Pose::default(),
                Pose {
                    position: origin,
                    ..Pose::default()
                },
                bounds,
                scale,
                1,
                Some(&mesh),
            )
            .placement(&[])
        };
        assert!((fit(1.) - 0.004).abs() < 1e-6);
        assert!((fit(1.25) - 0.0065).abs() < 1e-6);
        assert!((fit(0.75) - 0.0015).abs() < 1e-6);
    }
    #[test]
    fn a_wide_head_outside_the_overlap_does_not_push_the_next_layer_away() {
        let mut faces = Vec::new();
        for (y, width) in [(0., 0.006), (0.4, 0.03)] {
            for sign in [-1., 1.] {
                for x in 0..10 {
                    let p = Vec3::new(0.001 * x as f32, y, width * sign);
                    faces.push([p, p + Vec3::X * 0.001, p + Vec3::Y * 0.001]);
                }
            }
        }
        let inner = Footprint::new(
            Pose::default(),
            Pose::default(),
            Bounds {
                lo: Vec3::new(-0.02, -0.05, -0.03),
                hi: Vec3::new(0.02, 0.45, 0.03),
            },
            1.,
            0,
            Some(&faces),
        );
        let layers = [(inner, 0.)];
        let above = |y| {
            Footprint::new(
                Pose {
                    position: Vec3::Y * y,
                    ..Pose::default()
                },
                Pose::default(),
                Bounds {
                    lo: Vec3::splat(-0.02),
                    hi: Vec3::splat(0.02),
                },
                1.,
                2,
                None,
            )
            .placement(&layers)
        };
        assert!(above(0.) + 0.01 < above(0.4));
    }
    #[test]
    fn constrain_only_out_of_plane_motion() {
        let a = Quat::from_scaled_axis(Vec3::new(0.11, 0., 0.09));
        let c = constrain(a, Vec3::Z).to_scaled_axis();
        assert!(c.x.abs() <= 0.0123 && (c.z - 0.09).abs() < 1e-5);
    }
}
