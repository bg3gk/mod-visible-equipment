//! A displayed actor and its inventory owner may be different entities.
//! Compare each borrowed visual with the full identity before reuse.
use crate::{
    engine::{Handle, Name, Pose, Rig, Visual, World, bone_world, resource_name},
    runtime::Live,
};
use glam::Vec3;

/// Comparison data only. Resolve the handle again in the current world
/// before using a visual. Both a rebuilt bone table and a changed count
/// on the same allocation can invalidate a cached socket index.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(in crate::engine) struct Part {
    pub(in crate::engine) handle: Handle,
    pub(in crate::engine) model: usize,
    pub(in crate::engine) resource: usize,
    pub(in crate::engine) scene: usize,
    pub(in crate::engine) rig: usize,
    pub(in crate::engine) skeleton: u32,
    pub(in crate::engine) bones: usize,
    pub(in crate::engine) count: u16,
}
impl Part {
    pub(in crate::engine) fn new(handle: Handle, v: &Visual) -> Self {
        Self::sample(handle, v).0
    }
    pub(super) fn sample(handle: Handle, v: &Visual) -> (Self, Option<&Rig>) {
        let (key, rig) = v.rig_sample();
        (Self::from_rig(handle, v, key, rig), rig)
    }
    fn from_rig(handle: Handle, v: &Visual, key: usize, rig: Option<&Rig>) -> Self {
        Self {
            handle,
            model: v.key(),
            resource: v.resource,
            scene: v.scene,
            rig: key,
            skeleton: rig.map_or(u32::MAX, |r| r.id.id),
            bones: rig.map_or(0, |r| r.bones as usize),
            count: rig.map_or(0, |r| r.count),
        }
    }
    pub(in crate::engine) fn model_key(self) -> (Handle, usize, usize, usize) {
        (self.handle, self.model, self.resource, self.scene)
    }
    pub(in crate::engine) fn skeleton_key(self) -> (usize, u32, usize, u16) {
        (self.rig, self.skeleton, self.bones, self.count)
    }
    #[cfg(test)]
    pub(in crate::engine) fn successors(self) -> [Self; 8] {
        [
            Self {
                handle: self.handle + 1,
                ..self
            },
            Self {
                model: self.model + 1,
                ..self
            },
            Self {
                resource: self.resource + 1,
                ..self
            },
            Self {
                scene: self.scene + 1,
                ..self
            },
            Self {
                rig: self.rig + 1,
                ..self
            },
            Self {
                skeleton: self.skeleton.wrapping_add(1),
                ..self
            },
            Self {
                bones: self.bones + 1,
                ..self
            },
            Self {
                count: self.count + 1,
                ..self
            },
        ]
    }
    pub(in crate::engine) fn resolve<'a>(self, w: &'a World<'_>) -> Option<&'a Visual> {
        w.displayed(self.handle)
            .filter(|v| Self::new(self.handle, v) == self)
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq, Hash)]
pub(crate) struct Identity {
    pub(in crate::engine) world: u64,
    pub(in crate::engine) owner: Handle,
    pub(in crate::engine) root: Part,
}

#[derive(Hash)]
pub(in crate::engine) enum Placement {
    Weapon(u8),
    Belt(u8),
    Shield,
}
#[derive(Clone, Copy)]
pub(crate) struct Wearer<'a> {
    pub(in crate::engine) id: Identity,
    pub(in crate::engine) root: &'a Visual,
}
impl<'a> Wearer<'a> {
    pub(in crate::engine) fn new(
        live: &Live,
        actor: Handle,
        owner: Handle,
        root: &'a Visual,
    ) -> Self {
        Self {
            id: Identity {
                world: live.world_generation,
                owner,
                root: Part::new(actor, root),
            },
            root,
        }
    }
    pub fn displayed(w: &'a World, live: &Live, actor: Handle) -> Option<Self> {
        let v = w.displayed(actor)?;
        let owner = live.subjects.get(&actor)?.owner;
        if v.scene == 0
            || v.index < 0
            || !v.children.valid(512)
            || v.transform.scale.y <= 0.01
            || !v.transform.scale.y.is_finite()
        {
            return None;
        }
        let wearer = Self::new(live, actor, owner, v);
        (wearer.id.root.bones != 0).then_some(wearer)
    }
    pub fn profile(self) -> Option<Profile<'a>> {
        Profile::read(Some(self.root))
    }
    pub fn identity(self) -> Identity {
        self.id
    }
    pub fn bone(self, index: i32) -> Option<Pose> {
        bone_world(self.root, index)
    }
    pub fn front(self) -> Vec3 {
        self.root.transform.q * Vec3::Z
    }
    pub fn pose(self) -> PoseSource<'a> {
        PoseSource::new(self.root)
    }
    pub fn scale(self) -> f32 {
        self.root.transform.scale.y
    }
}
impl Identity {
    pub(super) fn current(self, live: &Live) -> bool {
        self.world == live.world_generation
            && live
                .subjects
                .get(&self.root.handle)
                .is_some_and(|s| s.owner == self.owner)
    }
    /// A successful identity check authorizes this lookup's borrow only.
    /// An engine call can replace a visual even at its previous address.
    pub fn resolve<'a>(self, w: &'a World<'_>) -> Option<Wearer<'a>> {
        self.attached(w.displayed(self.root.handle)?, Part::new)
    }
    fn attached(
        self,
        root: &Visual,
        sample: impl FnOnce(Handle, &Visual) -> Part,
    ) -> Option<Wearer<'_>> {
        (root.index >= 0 && self.root.bones != 0 && sample(self.root.handle, root) == self.root)
            .then_some(Wearer { id: self, root })
    }
    pub(in crate::engine) fn matches(self, v: &Visual) -> bool {
        self.root.bones != 0 && Part::new(self.root.handle, v) == self.root
    }
    pub(in crate::engine) fn accepts(self, world: u64, actor: Handle, owner: Handle) -> bool {
        self.world == world && self.root.handle == actor && self.owner == owner
    }
}
#[derive(Clone, Copy)]
pub(crate) struct PoseSource<'a> {
    visual: &'a Visual,
    transfer: Option<(&'a Rig, &'a Rig)>,
}
impl<'a> PoseSource<'a> {
    pub(super) fn new(visual: &'a Visual) -> Self {
        Self {
            visual,
            transfer: None,
        }
    }
    pub(super) fn preview(visual: &'a Visual, from: &'a Rig, to: &'a Rig) -> Self {
        Self {
            visual,
            transfer: Some((from, to)),
        }
    }
    pub fn scale(self) -> f32 {
        self.visual.transform.scale.y
    }
    pub fn bone(self, index: i32) -> Option<Pose> {
        let index = if let Some((from, to)) = self.transfer {
            corresponding_bone(from, to, index.try_into().ok()?)? as i32
        } else {
            index
        };
        bone_world(self.visual, index)
    }
}

/// A recreated rig can keep its asset ID while reordering its bones.
pub(in crate::engine) fn corresponding_bone(from: &Rig, to: &Rig, index: usize) -> Option<usize> {
    if index >= usize::from(from.count) {
        return None;
    }
    target_bone(
        from.bone_label(index),
        index,
        from.id == to.id,
        usize::from(to.count),
        |i| to.bone_label(i),
    )
}
fn target_bone(
    name: Name,
    source: usize,
    same_rig: bool,
    count: usize,
    label: impl Fn(usize) -> Name,
) -> Option<usize> {
    if name == Name::default() {
        return None;
    }
    if same_rig && source < count && label(source) == name {
        return Some(source);
    }
    let mut matches = (0..count).filter(|&i| label(i) == name);
    let index = matches.next()?;
    matches.next().is_none().then_some(index)
}

/// Cache the compatibility decision for this asset and bone table. A new
/// table on a surviving skeleton can have different available anchors.
#[derive(Copy, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ProfileId {
    rig: Name,
    visual: Name,
    count: u16,
    bones: usize,
    resource: usize,
}
pub(crate) struct Profile<'a> {
    rig: &'a Rig,
    id: ProfileId,
}
impl<'a> Profile<'a> {
    pub(in crate::engine) fn read(v: Option<&'a Visual>) -> Option<Self> {
        let v = v.filter(|v| v.resource != 0)?;
        let rig = v.skeleton()?;
        let id = ProfileId {
            rig: rig.id,
            visual: resource_name(v),
            count: rig.count,
            bones: rig.bones as usize,
            resource: v.resource,
        };
        Some(Self { rig, id })
    }
    pub fn identity(&self) -> ProfileId {
        self.id
    }
    pub fn labels(&self) -> (String, String) {
        (self.id.rig.text(), self.id.visual.text())
    }
    pub fn bones(&self) -> impl Iterator<Item = String> + '_ {
        (0..usize::from(self.rig.count)).map(|i| self.rig.bone_label(i).text())
    }
}

#[cfg(test)]
mod fixture;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attachment_uses_only_the_current_lookup_and_rejects_an_unloaded_rig() {
        let mut visual = Visual::default();
        let actor = Identity {
            world: 8,
            owner: 100,
            root: Part {
                handle: 21,
                model: visual.key(),
                scene: 3,
                bones: 5,
                count: 18,
                ..Part::default()
            },
        };
        for successor in actor.root.successors() {
            assert!(actor.attached(&visual, |_, _| successor).is_none());
        }
        visual.index = -1;
        assert!(actor.attached(&visual, |_, _| panic!()).is_none());
        visual.index = 0;
        for channel in [2, 6] {
            visual.light_channel = channel;
            let wearer = actor
                .attached(&visual, |h, v| {
                    assert_eq!(h, 21);
                    assert_eq!(v.key(), actor.root.model);
                    actor.root
                })
                .unwrap();
            assert_eq!(wearer.root.light_channel, channel);
        }
        assert!(!actor.accepts(9, 21, 100));
        assert!(!actor.accepts(8, 22, 100));
        assert!(!actor.accepts(8, 21, 101));
    }
    #[test]
    fn a_belt_prop_a_stowed_item_and_a_fallback_shield_are_distinct_placements() {
        let actor = Identity {
            world: 1,
            owner: 2,
            root: Part {
                handle: 3,
                scene: 4,
                bones: 5,
                count: 6,
                ..Default::default()
            },
        };
        let part = Part {
            handle: 7,
            scene: 4,
            bones: 8,
            count: 9,
            ..Default::default()
        };
        let observe = |actor: Identity, part, kind, slot| {
            actor.placement(10, part, kind, 11).tokens(slot).unwrap()
        };
        let belt = observe(actor, part, Placement::Belt(0), 4);
        for (kind, slot) in [
            (Placement::Belt(1), 5),
            (Placement::Weapon(0), 0),
            (Placement::Shield, 1),
        ] {
            let other = observe(actor, part, kind, slot);
            assert_ne!(belt.model, other.model);
            assert_eq!(belt.skeleton, other.skeleton);
            assert_ne!(belt.generation, other.generation);
        }
        for other in [
            observe(
                Identity {
                    root: Part {
                        count: 10,
                        ..actor.root
                    },
                    ..actor
                },
                part,
                Placement::Belt(0),
                4,
            ),
            observe(actor, Part { count: 10, ..part }, Placement::Belt(0), 4),
        ] {
            assert_eq!(belt.model, other.model);
            assert_ne!(belt.skeleton, other.skeleton);
            assert_ne!(belt.generation, other.generation);
        }
    }

    #[test]
    fn a_rebuilt_rig_requires_a_matching_bone_name() {
        let name = Name { id: 42 };
        let other = Name { id: 24 };
        let find = |source, same, labels: &[Name]| {
            target_bone(name, source, same, labels.len(), |i| labels[i])
        };
        assert_eq!(find(0, true, &[other, name]), Some(1));
        assert_eq!(find(5, true, &[name]), Some(0));
        assert_eq!(find(0, false, &[name, name]), None);
        assert_eq!(find(0, true, &[other]), None);
    }
}
