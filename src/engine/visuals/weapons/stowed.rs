//! Collect the verified attachments once, immediately after animation.
//! Both collision and clipping must use that same instance and phase.
use super::super::joints::Proof;
use super::{AttachmentId, Loadout, Mount};
use crate::{
    engine::{Handle, Pose, Transform, Visual, World, fields::Permit},
    geometry::{Geometry, Mesh, Recipient},
    runtime::Live,
};
use glam::Vec3;

pub(crate) struct Stowed {
    id: AttachmentId,
    frame: u64,
    pub member: bool,
    lifetime: u64,
    proof: Proof,
    permit: Permit,
    pub shield: bool,
    pub model: Transform,
    pub mount: Transform,
    pub parent: Option<Pose>,
    pub scale: f32,
    pub outfit: (u64, u64),
}
impl Stowed {
    pub(super) fn sample(
        pair: &Mount,
        gear: Loadout<'_>,
        proof: Proof,
        (root, child): (&Visual, &Visual),
        mount: Transform,
        parent: Option<Pose>,
        outfit: (u64, u64),
    ) -> Option<Self> {
        let actor = gear.actor;
        if child.scene != actor.root.scene || child.resource == 0 {
            return None;
        }
        let subject = gear.live.subjects.get(&actor.root.handle)?;
        if subject.owner != actor.owner {
            return None;
        }
        let shield = pair.id.slot == 1
            && root
                .skeleton()
                .is_some_and(|r| r.bone_label(proof.bone()).text() == "Dummy_Sheath_Shield");
        if pair.id.slot == 1 && !shield {
            return None;
        }
        Some(Self {
            id: pair.id,
            outfit,
            frame: gear.live.frame,
            member: subject.member,
            lifetime: pair.lifetime,
            proof,
            permit: pair.installed.as_ref()?.grant.permit(),
            shield,
            model: child.transform,
            mount,
            parent,
            scale: root.transform.scale.y,
        })
    }
    pub fn actor(&self) -> Handle {
        self.id.actor.root.handle
    }
    pub fn slot(&self) -> u8 {
        self.id.slot
    }
    pub fn same_actor(&self, other: &Self) -> bool {
        self.id.actor == other.id.actor
    }
    pub fn lifetime(&self) -> u64 {
        self.lifetime
    }
    pub fn same_part(&self, other: &Self) -> bool {
        self.id.part.handle == other.id.part.handle || self.id.part.model == other.id.part.model
    }
    fn current<'a>(&self, w: &'a World, live: &Live) -> Option<(&'a Visual, &'a Visual)> {
        if self.frame != live.frame {
            return None;
        }
        let (root, child) = self.id.resolve(w, live)?;
        if child.transform != self.model
            || child.index < 0
            || root.index < 0
            || live.types.hidden(*w, self.id.part.handle)
        {
            return None;
        }
        Some((root, child))
    }
    pub(in crate::engine) fn checked<'a>(
        &self,
        w: &'a World,
        live: &Live,
    ) -> Option<(&'a Visual, Recipient)> {
        let (root, child) = self.current(w, live)?;
        self.proof.resolve(root, child)?;
        Some((child, self.id.recipient()))
    }
    pub fn mesh(&self, w: World, live: &Live, geo: &Geometry) -> Option<(u64, Mesh)> {
        let (v, r) = self.checked(&w, live)?;
        let (generation, _, mesh) = geo.measured(v, r)?;
        Some((generation, mesh.clone()))
    }
    pub fn displace(&self, w: World, live: &Live, delta: Vec3) {
        if !self.shield || !self.permit.current() {
            return;
        }
        let Some((root, child)) = self.current(&w, live) else {
            return;
        };
        let Some(endpoints) = self.proof.resolve(root, child) else {
            return;
        };
        if let Some(pose) = offset(self.mount, endpoints.pose(), delta) {
            endpoints.place(pose)
        }
    }
}
fn offset(base: Transform, current: Transform, delta: Vec3) -> Option<Transform> {
    let position = base.position + delta;
    (current == base && position.is_finite()).then_some(Transform { position, ..base })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_sampled_shield_pose_can_be_displaced() {
        let base = Transform::default();
        let correction = Vec3::X * 0.005;
        let once = offset(base, base, correction).unwrap();
        for _ in 0..10 {
            assert!(offset(base, once, correction).is_none());
            assert_eq!(offset(base, base, correction), Some(once));
        }
        assert_eq!(once.position, correction);
        assert!(
            offset(
                base,
                Transform {
                    scale: Vec3::splat(0.8),
                    ..base
                },
                correction
            )
            .is_none()
        );
        assert!(offset(base, base, Vec3::NAN).is_none());
    }
}
