//! A fallback shield is a private client allocation. The native wardrobe,
//! inventory and original item never become owned by the mod.
use super::{Identity, Loadout, Part, Placement, Wearer};
use crate::{
    engine::{ecs::ComponentState, inventory::template, *},
    runtime::Live,
    ui,
    visibility::Slot,
};
use glam::Vec3;

fn anchor(rig: &Rig, name: &str) -> Option<i32> {
    (0..rig.count as usize)
        .find(|&i| rig.bone_label(i).text() == name)
        .map(|x| x as i32)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Origin {
    actor: Identity,
    item: Handle,
    template: Name,
    resource: usize,
}
// A copy can survive a transition between stowed publications. Reusing
// its authorization also requires the same draw and visibility provider.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Source {
    origin: Origin,
    drawn: DrawState,
    table: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShieldSlot {
    Table(Slot, DrawState),
    Private { slot: Slot, refresh: bool },
}
impl Loadout<'_> {
    pub fn shield(self) -> Option<Source> {
        // Only an observed absence of the wardrobe permits a private
        // source. The table still arbitrates its visibility if present.
        if self.actor.root.handle != self.actor.owner
            || self.contributors != self.live.services_revision
            || !matches!(
                self.world
                    .component_state(self.actor.root.handle, self.live.types.equipment),
                Some(ComponentState::Absent)
            )
        {
            return None;
        }
        let drawn = self
            .live
            .types
            .drawn_state(self.world, self.actor.root.handle);
        if !drawn.allows_private_shield() || self.wearer().is_none() {
            return None;
        }
        let actor = self.actor;
        let item = self.live.gear(self.world, actor.root.handle)[1];
        if !valid(item) {
            return None;
        }
        let t = &self.live.types;
        let name = template(
            self.world,
            item,
            self.world.ty("eoc::templates::OriginalTemplateComponent"),
            t,
        );
        let resource = props::item_template(name);
        if resource == 0
            || !(t.shield(self.world, item) || self.live.template_family(resource) == "Shield")
        {
            return None;
        }
        let origin = Origin {
            actor,
            item,
            template: name,
            resource,
        };
        let table = match self.world.component_state(actor.root.handle, t.rows)? {
            ComponentState::Present(_) => true,
            ComponentState::Absent => false,
            ComponentState::Expired => return None,
        };
        Some(Source {
            origin,
            drawn,
            table,
        })
    }
}

impl Source {
    #[cfg(test)]
    pub(crate) fn fixture(drawn: DrawState, table: bool) -> Self {
        Self {
            origin: Origin {
                actor: Identity {
                    owner: 10,
                    root: Part {
                        handle: 10,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                item: 20,
                template: Name { id: 4 },
                resource: 5,
            },
            drawn,
            table,
        }
    }

    /// A visibility table can precede the wardrobe that consumes it. In
    /// that case the slot belongs exclusively to the existing row provider.
    pub fn slot(self, child: Option<ShieldId>, previous: Option<Self>) -> Option<ShieldSlot> {
        let source = self.origin;
        let actor = source.actor;
        if child.is_some_and(|id| id.source != source) {
            return None;
        }
        let slot = |visual| Slot {
            item: source.item,
            visual,
            ..Slot::default()
        };
        Some(if self.table {
            ShieldSlot::Table(slot(SlotVisual::empty(actor)), self.drawn)
        } else {
            ShieldSlot::Private {
                slot: slot(SlotVisual::private(
                    actor,
                    (source.item, source.template, source.resource),
                    child.map(|id| (id.child, id.allocation)),
                )),
                refresh: previous != Some(self),
            }
        })
    }
}
#[derive(PartialEq, Eq, Clone, Copy)]
pub(crate) struct ShieldId {
    source: Origin,
    allocation: u64,
    child: Part,
}
#[cfg(test)]
impl ShieldId {
    pub(crate) fn fixture(source: Source, allocation: u64) -> Self {
        Self {
            source: source.origin,
            allocation,
            child: Part {
                handle: 12,
                ..Default::default()
            },
        }
    }
}
pub(crate) struct Sample {
    pub id: ShieldId,
    pub attached: bool,
}
pub(crate) struct Follow {
    pub centre: Vec3,
    pub parent: Option<Pose>,
    pub front: Vec3,
    pub scale: f32,
}
pub(crate) struct Anchor {
    pub bone: i32,
    pub pose: Pose,
    pub target: PlacementTarget,
}
pub(crate) struct ShieldLease {
    source: Origin,
    copy: props::Private,
}
impl ShieldLease {
    pub fn create(gear: Loadout<'_>, source: Source) -> Option<Self> {
        if gear.shield() != Some(source) {
            return None;
        }
        let source = source.origin;
        let copy = props::Private::spawn(gear.world, source.template, source.actor.root.scene)?;
        Some(Self { source, copy })
    }
    pub fn follows(&self, gear: Loadout<'_>, source: Source) -> bool {
        source.origin == self.source && self.copy.present(gear.world) != Some(false)
    }
    fn observed<'a>(&self, gear: &'a Loadout<'_>) -> Option<(Sample, Wearer<'a>, &'a Visual)> {
        let actor = self.source.actor;
        if gear.actor != actor || self.copy.present(gear.world) != Some(true) {
            return None;
        }
        let wearer = gear.wearer()?;
        let v = gear.world.displayed(self.copy.handle)?;
        if v.resource == 0 || !v.in_scene_or_loading(actor.root.scene) {
            return None;
        }
        let mut child = Part::new(self.copy.handle, v);
        // Loading may precede scene insertion. Require this exact scene
        // after insertion without generating a second fit for the same child.
        child.scene = actor.root.scene;
        let id = ShieldId {
            source: self.source,
            allocation: self.copy.allocation,
            child,
        };
        let attached = v.index >= 0 && v.scene == actor.root.scene;
        Some((Sample { id, attached }, wearer, v))
    }
    pub fn sample(&self, gear: Loadout<'_>) -> Option<Sample> {
        Some(self.observed(&gear)?.0)
    }
    pub fn follow(&self, gear: Loadout<'_>, id: ShieldId, bone: i32) -> Option<Follow> {
        let (sample, actor, child) = self.observed(&gear)?;
        if sample.id != id {
            return None;
        }
        Some(Follow {
            centre: child.local_box.centre(),
            parent: actor.bone(bone),
            front: actor.front(),
            scale: actor.scale(),
        })
    }
    pub fn anchor(&self, gear: Loadout<'_>, id: ShieldId) -> Option<Anchor> {
        let (sample, actor, _) = self.observed(&gear)?;
        if sample.id != id {
            return None;
        }
        let root = actor.root;
        let child = gear
            .world
            .lit_prop(self.copy.handle, root.scene, root.light_channel)?;
        let bone = anchor(root.skeleton()?, "Dummy_Sheath_Shield")?;
        let rig = child.skeleton()?;
        let pose = bone_pose(rig, anchor(rig, "Dummy_Sheath")?)?;
        let target = self.source.actor.placement(
            self.source.item,
            id.child,
            Placement::Shield,
            id.allocation,
        );
        Some(Anchor { bone, pose, target })
    }
    /// A deferred placement can keep its lease. A lost authorization cannot.
    pub fn place(
        &self,
        gear: Loadout<'_>,
        ui: &mut ui::State,
        id: ShieldId,
        source: Source,
        pose: Transform,
    ) -> bool {
        let w = gear.world;
        let actor = self.source.actor;
        if self.source != source.origin {
            return false;
        }
        let placed = self.sample(gear).is_some_and(|s| s.id == id)
            && props::place(w, self.copy.handle, actor.root.scene, pose);
        if gear.shield() != Some(source) {
            return false;
        }
        if placed && self.sample(gear).is_some_and(|s| s.id == id) {
            ui.sync_fade(w, self.copy.handle, actor.root.handle, false)
        }
        true
    }
}

#[derive(Default)]
pub(crate) struct Retirements(props::Retirements);
impl Retirements {
    pub fn collect(&mut self, w: World, live: &Live) {
        self.0.collect(w, live.world_generation)
    }
    pub fn release(&mut self, w: World, ui: &mut ui::State, lease: ShieldLease) {
        if lease.copy.present(w) == Some(true) {
            ui.release_fade(w, lease.copy.handle)
        }
        self.0.release(w, lease.source.actor.world, lease.copy);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_off_hand_copy_cannot_follow_a_replaced_source() {
        let source = Source::fixture(DrawState::character(0), false);
        let child = ShieldId::fixture(source, 11);
        let stowed = Source {
            drawn: DrawState::character(3),
            ..source
        };
        assert!(matches!(
            stowed.slot(Some(child), Some(source)),
            Some(ShieldSlot::Private { refresh: true, .. })
        ));
        for origin in [
            Origin {
                item: 21,
                ..source.origin
            },
            Origin {
                template: Name { id: 6 },
                ..source.origin
            },
            Origin {
                resource: 7,
                ..source.origin
            },
            Origin {
                actor: Identity {
                    world: 1,
                    ..source.origin.actor
                },
                ..source.origin
            },
        ] {
            let next = Source { origin, ..source };
            assert!(next.slot(Some(child), Some(source)).is_none());
            assert!(matches!(
                next.slot(None, Some(source)),
                Some(ShieldSlot::Private { refresh: true, .. })
            ));
        }
    }
}
