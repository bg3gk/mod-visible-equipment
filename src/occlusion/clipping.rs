//! Shield-space clipping policy. All inputs are copied poses and frame numbers.
//! The provider verifies both attachments and the mesh before consulting it.
use crate::engine::Transform;
use glam::{Mat4, Quat, Vec3};

/// The direction of the shield face in socket, world and model coordinates.
/// Contact and clipping must apply the same nonuniform scale correction.
pub(super) struct Facing {
    pub socket: Vec3,
    pub world: Vec3,
    pub model: Vec3,
}
impl Facing {
    pub fn new(model: Transform, mount: Quat, parent: Quat) -> Option<Self> {
        if !mount.is_normalized() || !parent.is_normalized() || !model.q.is_normalized() {
            return None;
        }
        let socket = mount * Vec3::NEG_Y;
        let world = parent * socket;
        let model = ((model.q.conjugate() * world) * model.scale).try_normalize()?;
        Some(Self {
            socket,
            world,
            model,
        })
    }
}

fn matrix(t: Transform) -> Option<Mat4> {
    if !t.q.is_normalized()
        || !t.position.is_finite()
        || !t.scale.is_finite()
        || t.scale.min_element() < 0.01
        || t.scale.max_element() > 10.0
    {
        return None;
    }
    Some(Mat4::from_scale_rotation_translation(
        t.scale, t.q, t.position,
    ))
}

pub(crate) struct Frame {
    inverse: Mat4,
    pub axis: Vec3,
    bias: f32,
}
impl Frame {
    pub fn new(model: Transform, mount: Quat, parent: Quat) -> Option<Self> {
        let inverse = matrix(model)?.inverse();
        let axis = Facing::new(model, mount, parent)?.model;
        // Keep a three-millimetre lip for motion between the sample and draw.
        let bias = -0.003 / model.scale.min_element();
        inverse.is_finite().then_some(Self {
            inverse,
            axis,
            bias,
        })
    }

    pub fn project(&self, weapon: Transform) -> Option<Projection> {
        let relative = self.inverse * matrix(weapon)?;
        relative.is_finite().then_some(Projection {
            relative,
            bias: self.bias,
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Projection {
    pub relative: Mat4,
    pub bias: f32,
}

pub(crate) enum Reuse {
    Current,
    Waiting,
    Handoff,
    Replace,
}

/// A completed cut can bridge continuous motion for one frame. An unfinished
/// job can stay queued across small changes, without renewing this allowance.
pub(crate) struct History {
    exact: u64,
    pub used: u64,
}
impl History {
    pub fn new(frame: u64) -> Self {
        Self {
            exact: frame,
            used: frame,
        }
    }
    pub fn observe(&mut self, frame: u64, job: Projection, next: Projection, ready: bool) -> Reuse {
        self.used = frame;
        if (next.bias - job.bias).abs() >= 0.00001 {
            return Reuse::Replace;
        }
        if job.relative.abs_diff_eq(next.relative, 0.0002) {
            self.exact = frame;
            return Reuse::Current;
        }
        if !job.relative.abs_diff_eq(next.relative, 0.008) {
            return Reuse::Replace;
        }
        if !ready {
            return Reuse::Waiting;
        }
        if frame.checked_sub(self.exact) == Some(1) {
            Reuse::Handoff
        } else {
            Reuse::Replace
        }
    }
}

#[derive(Default)]
pub(crate) struct Budget {
    triangles: usize,
}
impl Budget {
    pub fn admit(&mut self, plans: usize, triangles: usize) -> bool {
        if plans >= 64 || triangles > 65536 - self.triangles {
            return false;
        }
        self.triangles += triangles;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_nonuniform_shield_faces_contact_and_clipping() {
        let model = Transform {
            position: Vec3::new(1., 2., 3.),
            q: Quat::from_rotation_x(0.4),
            scale: Vec3::new(0.5, 2., 1.),
        };
        let mount = Quat::from_rotation_z(0.6);
        let parent = Quat::from_rotation_y(0.1);
        let facing = Facing::new(model, mount, parent).unwrap();
        let frame = Frame::new(model, mount, parent).unwrap();
        assert_eq!(frame.axis, facing.model);
        let normal = (model.q * (frame.axis / model.scale)).normalize();
        assert!(normal.abs_diff_eq(facing.world, 1e-6));
        let projected = frame.project(model).unwrap();
        assert!(projected.relative.abs_diff_eq(Mat4::IDENTITY, 1e-5));
        assert_eq!(projected.bias, -0.006);
        assert!(Frame::new(model, Quat::NAN, parent).is_none());
        assert!(
            frame
                .project(Transform {
                    scale: Vec3::ZERO,
                    ..model
                })
                .is_none()
        );
        assert!(
            frame
                .project(Transform {
                    position: Vec3::NAN,
                    ..model
                })
                .is_none()
        );
    }

    #[test]
    fn motion_supports_one_adjacent_frame_without_renewing_an_old_job() {
        let job = Projection {
            relative: Mat4::IDENTITY,
            bias: -0.003,
        };
        let shift = |amount| Projection {
            relative: Mat4::from_translation(Vec3::X * amount),
            ..job
        };
        let near = shift(0.002);
        let mut h = History::new(5);
        assert!(matches!(h.observe(6, job, near, true), Reuse::Handoff));
        assert!(matches!(h.observe(7, job, near, true), Reuse::Replace));
        assert!(matches!(h.observe(8, job, job, true), Reuse::Current));
        assert!(matches!(h.observe(9, job, near, false), Reuse::Waiting));
        assert!(matches!(h.observe(10, job, near, true), Reuse::Replace));
        assert!(matches!(
            h.observe(11, job, shift(0.1), false),
            Reuse::Replace
        ));
        let resized = Projection {
            bias: -0.006,
            ..job
        };
        assert!(matches!(h.observe(12, job, resized, true), Reuse::Replace));
        assert!(matches!(h.observe(13, job, job, true), Reuse::Current));
        assert!(matches!(h.observe(15, job, near, true), Reuse::Replace));
        assert!(matches!(h.observe(1, job, near, true), Reuse::Replace));
    }

    #[test]
    fn rejected_parts_do_not_spend_the_remaining_triangle_budget() {
        let mut budget = Budget::default();
        assert!(!budget.admit(64, 50));
        assert!(budget.admit(0, 65535));
        assert!(!budget.admit(1, usize::MAX));
        assert!(budget.admit(63, 1));
        assert!(!budget.admit(63, 1));
    }
}
