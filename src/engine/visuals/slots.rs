//! Compare the complete displayed slot, including secondary native pieces.
//! A missing model has no public model or skeleton token. Changes to the
//! pending parent or child handles must still end the previous lifetime.
use super::actor::Part;
use crate::engine::{Handle, Types, World, valid};
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Default, Copy, Clone, PartialEq, Eq)]
pub(crate) struct SlotVisual {
    models: u64,
    skeletons: u64,
    displayed: bool,
    posed: bool,
}

impl SlotVisual {
    pub(crate) fn displayed(self) -> bool {
        self.displayed
    }

    pub(super) fn empty(parent: super::actor::Identity) -> Self {
        Self::sample(parent.owner, Some(parent.root), &[], |_| None)
    }

    pub(in crate::engine) fn private(
        parent: super::actor::Identity,
        source: impl Hash,
        child: Option<(Part, u64)>,
    ) -> Self {
        let mut slot = match child {
            None => Self::empty(parent),
            Some((part, _)) => {
                Self::sample(parent.owner, Some(parent.root), &[part.handle], |_| {
                    Some(part)
                })
            }
        };
        // A private allocation can reuse the previous child handle, and a
        // template can change before a replacement model has been published.
        let mut models = DefaultHasher::new();
        (slot.models, source, child.map(|(_, allocation)| allocation)).hash(&mut models);
        slot.models = models.finish();
        slot
    }

    pub(in crate::engine) fn sample(
        owner: Handle,
        parent: Option<Part>,
        parts: &[Handle],
        mut read: impl FnMut(Handle) -> Option<Part>,
    ) -> Self {
        Self::sample_parts(owner, parent, parts, |_, handle| read(handle).ok_or(()))
    }

    /// A role can publish a pending or detached component on the very same
    /// handle. Preserve such transitions without exporting a displayed model.
    pub(in crate::engine) fn sample_parts<G: Hash>(
        owner: Handle,
        parent: Option<Part>,
        parts: &[Handle],
        mut read: impl FnMut(usize, Handle) -> Result<Part, G>,
    ) -> Self {
        let mut models = DefaultHasher::new();
        let mut skeletons = DefaultHasher::new();
        owner.hash(&mut models);
        parent.map(Part::model_key).hash(&mut models);
        parent.map(Part::skeleton_key).hash(&mut skeletons);
        let mut displayed = false;
        let mut posed = false;
        for (index, &handle) in parts.iter().enumerate() {
            let part = read(index, handle)
                .map_err(|gap| gap.hash(&mut models))
                .ok();
            (handle, part.map(Part::model_key)).hash(&mut models);
            part.map(Part::skeleton_key).hash(&mut skeletons);
            displayed |= part.is_some();
            posed |= part.is_some_and(|p| p.bones != 0);
        }
        Self {
            models: models.finish(),
            skeletons: skeletons.finish(),
            displayed,
            posed,
        }
    }

    pub(crate) fn target(
        self,
        world: u64,
        actor: Handle,
        item: Handle,
        lifetime: u64,
    ) -> super::VisibilityTarget {
        super::VisibilityTarget::slot(
            world,
            actor,
            item,
            self.displayed.then_some(self.models),
            self.posed.then_some(self.skeletons),
            lifetime,
        )
    }
}

impl Types {
    pub(crate) fn slot_visuals(
        self,
        w: World,
        actor: Handle,
        owner: Handle,
        items: &[Handle; 4],
    ) -> [SlotVisual; 4] {
        if !items.iter().copied().any(valid) {
            return Default::default();
        }
        let equipment = self.equipment_data(w, actor);
        let read = |handle| w.displayed(handle).map(|v| Part::new(handle, v));
        let parent = read(actor);
        std::array::from_fn(|i| {
            if !valid(items[i]) {
                return SlotVisual::default();
            }
            let parts = equipment
                .and_then(|eq| eq.slot((i + 3) as u8, 128))
                .filter(|entry| entry.item == items[i])
                .map_or(&[][..], |entry| entry.parts());
            SlotVisual::sample(owner, parent, parts, read)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visibility::Scene;
    fn observed(slot: SlotVisual) -> gatekit_sdk::equipment::visibility::Observation {
        slot.target(1, 2, 3, 4)
            .observation(0, &Scene::default(), false, true, true)
    }
    #[test]
    fn the_parent_and_every_native_part_participate_in_visibility() {
        let parent = Part {
            handle: 2,
            model: 4,
            scene: 9,
            rig: 10,
            skeleton: 11,
            bones: 12,
            count: 13,
            resource: 1,
        };
        let first = Part {
            handle: 40,
            model: 41,
            ..parent
        };
        let second = Part {
            handle: 50,
            model: 51,
            ..parent
        };
        let collect = |a: Part, b: Part, c: Part| {
            SlotVisual::sample(1, Some(a), &[b.handle, c.handle], |h| {
                Some(if h == b.handle { b } else { c })
            })
        };
        let original = collect(parent, first, second);
        let token = observed(original);
        assert_ne!(token.model, 0);
        assert_ne!(token.skeleton, 0);
        assert_eq!(
            token.generation,
            observed(collect(parent, first, second)).generation
        );
        for value in parent
            .successors()
            .map(|p| collect(p, first, second))
            .into_iter()
            .chain(first.successors().map(|p| collect(parent, p, second)))
            .chain(second.successors().map(|p| collect(parent, first, p)))
        {
            assert!(value != original);
            assert_ne!(token.generation, observed(value).generation);
        }
        let resized = observed(collect(
            parent,
            first,
            Part {
                count: 14,
                ..second
            },
        ));
        assert_eq!(token.model, resized.model);
        assert_ne!(token.skeleton, resized.skeleton);
        let moved = observed(collect(
            Part {
                scene: 10,
                ..parent
            },
            first,
            second,
        ));
        assert_ne!(token.model, moved.model);
        assert_eq!(token.skeleton, moved.skeleton);
    }
    #[test]
    fn shield_allocations_templates_and_parent_bone_counts_expire_independently() {
        let mut owner = crate::engine::actor::Identity {
            owner: 2,
            root: Part {
                handle: 2,
                count: 4,
                ..Default::default()
            },
            ..Default::default()
        };
        let child = Part {
            handle: 72,
            model: 73,
            resource: 74,
            scene: 75,
            bones: 76,
            count: 2,
            ..Part::default()
        };
        let slot = |actor, template, child| SlotVisual::private(actor, template, child);
        let pending = slot(owner, 10, None);
        assert!(pending != SlotVisual::empty(owner));
        assert!(pending != slot(owner, 11, None));
        assert_eq!(observed(pending).model, 0);
        let first = observed(slot(owner, 10, Some((child, 1))));
        assert_ne!(first.model, 0);
        assert_ne!(
            first.generation,
            observed(slot(owner, 10, Some((child, 2)))).generation
        );
        owner.root.count = 5;
        let resized = observed(slot(owner, 10, Some((child, 1))));
        assert_eq!(first.model, resized.model);
        assert_ne!(first.skeleton, resized.skeleton);
        assert_ne!(first.generation, resized.generation);
    }

    #[test]
    fn changing_owner_ends_the_lifetime_of_the_same_preview() {
        let copy = Part {
            handle: 8,
            model: 9,
            scene: 10,
            bones: 11,
            ..Default::default()
        };
        let sample = |owner, child| SlotVisual::sample(owner, Some(copy), &[7], |_| child);
        assert!(sample(1, None) != sample(2, None));
        let child = Some(Part { handle: 7, ..copy });
        let first = observed(sample(1, child));
        let second = observed(sample(2, child));
        assert_ne!(first.model, second.model);
        assert_ne!(first.generation, second.generation);
        assert_eq!(first.skeleton, second.skeleton);
    }

    #[test]
    fn publication_is_distinct_from_a_reserved_slot() {
        let wait = |handle| SlotVisual::sample(1, None, &[handle], |_| None);
        assert!(wait(1) != wait(2));
        let pending = observed(wait(1));
        assert_eq!((pending.model, pending.skeleton), (0, 0));
        let display = observed(SlotVisual::sample(1, None, &[1], |handle| {
            Some(Part {
                handle,
                model: 9,
                ..Default::default()
            })
        }));
        assert_ne!(display.model, 0);
        assert_eq!(display.skeleton, 0);
        assert_ne!(pending.generation, display.generation);
    }
}
