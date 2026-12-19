//! Publish identities only after reducing all native data to opaque tokens.
//! Attribution can describe an empty slot. Placement requires a model and
//! is valid only for the slot selected by the matching native provider.
use super::actor::{Identity, Part, Placement};
use crate::engine::Handle;
use std::{
    hash::{BuildHasher, Hash, RandomState},
    sync::LazyLock,
};

#[derive(Clone, Copy)]
pub(crate) struct Tokens {
    pub world: u64,
    pub entity: u64,
    pub item: u64,
    pub model: u64,
    pub skeleton: u64,
    pub generation: u64,
}

impl Tokens {
    fn new(
        world: u64,
        actor: Handle,
        item: Handle,
        model: Option<impl Hash>,
        rig: Option<impl Hash>,
        lifetime: impl Hash,
    ) -> Self {
        static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);
        // The zero token denotes an unavailable field in GateKit.
        let entity = KEY.hash_one(("entity", world, actor)).max(1);
        let item = KEY.hash_one(("item", world, item)).max(1);
        let model = model.map_or(0, |key| KEY.hash_one(("display", world, key)).max(1));
        let skeleton = rig.map_or(0, |key| KEY.hash_one(("skeleton", world, key)).max(1));
        let generation = KEY
            .hash_one(("attachment", world, entity, item, model, skeleton, lifetime))
            .max(1);
        Self {
            world,
            entity,
            item,
            model,
            skeleton,
            generation,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct PlacementTarget {
    ids: Tokens,
    slot: u8,
}

impl PlacementTarget {
    pub(crate) fn tokens(self, slot: usize) -> Option<Tokens> {
        (slot == usize::from(self.slot)).then_some(self.ids)
    }
}

impl Identity {
    pub(in crate::engine) fn placement(
        self,
        item: Handle,
        child: Part,
        kind: Placement,
        lifetime: impl Hash,
    ) -> PlacementTarget {
        let slot = match kind {
            Placement::Weapon(i) => i,
            Placement::Belt(i) => 4 + i,
            Placement::Shield => 1,
        };
        PlacementTarget {
            slot,
            ids: Tokens::new(
                self.world,
                self.root.handle,
                item,
                Some((self.owner, self.root.model_key(), child.model_key(), kind)),
                Some((self.root.skeleton_key(), child.skeleton_key())),
                lifetime,
            ),
        }
    }
}

pub(crate) struct VisibilityTarget(Tokens);

impl VisibilityTarget {
    pub(super) fn slot(
        world: u64,
        actor: Handle,
        item: Handle,
        model: Option<u64>,
        rig: Option<u64>,
        lifetime: u64,
    ) -> Self {
        Self(Tokens::new(world, actor, item, model, rig, lifetime))
    }

    pub(crate) fn tokens(self) -> Tokens {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_visuals_and_reused_slots_have_distinct_lifetimes() {
        let item = |birth| VisibilityTarget::slot(1, 2, 3, None, None, birth).tokens();
        let first = item(4);
        assert_eq!((first.model, first.skeleton), (0, 0));
        assert_eq!(first.generation, item(4).generation);
        assert_eq!(first.item, item(5).item);
        assert_ne!(first.generation, item(5).generation);
        let loaded = VisibilityTarget::slot(1, 2, 3, Some(7), Some(8), 5).tokens();
        assert_ne!(loaded.model, 0);
        assert_ne!(loaded.skeleton, 0);
        assert_ne!(loaded.generation, item(5).generation);
    }

    #[test]
    fn a_placement_cannot_address_a_different_slot_or_world() {
        let actor = Identity {
            world: 32,
            owner: 14,
            root: Part {
                handle: 7,
                ..Default::default()
            },
        };
        let place = |actor: Identity, kind| actor.placement(7, Part::default(), kind, 10);
        for (kind, slot) in [
            (Placement::Weapon(2), 2),
            (Placement::Shield, 1),
            (Placement::Belt(3), 7),
        ] {
            let placement = place(actor, kind);
            let target = placement.tokens(slot).unwrap();
            assert_ne!(target.item, target.entity);
            for other in 0..8 {
                assert_eq!(placement.tokens(other).is_some(), slot == other);
            }
        }
        let other = Identity { world: 33, ..actor };
        let original = place(actor, Placement::Weapon(2)).tokens(2).unwrap();
        let next = place(other, Placement::Weapon(2)).tokens(2).unwrap();
        assert_ne!(next.entity, original.entity);
        assert_ne!(next.item, original.item);
        assert_ne!(next.generation, original.generation);
    }
}
