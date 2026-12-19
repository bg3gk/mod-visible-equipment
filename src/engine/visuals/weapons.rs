//! Native weapon queries and callback-scoped mutation. Domain code receives
//! copied fitting data and a lease which it cannot turn into a native pointer.
mod stowed;
pub(crate) use stowed::Stowed;
mod outfit;
pub(crate) use outfit::Layer;
mod shield;
use super::{
    actor::{Identity, Part, Placement, PoseSource, Wearer},
    joints::{Native, Sockets},
};
use crate::{
    engine::{inventory::template, *},
    geometry::{Geometry, Mesh, Recipient},
    runtime::Live,
    ui,
};
use glam::{Quat, Vec3};
pub(crate) use shield::{Retirements, ShieldId, ShieldLease, ShieldSlot, Source as ShieldSource};
use std::{
    cell::RefCell,
    hash::{DefaultHasher, Hash, Hasher},
    sync::atomic::{AtomicU64, Ordering},
};

/// A selection can span private prop creation and socket writes. Keep the
/// identity across those calls and obtain fresh views inside each query.
#[derive(Clone, Copy)]
pub(crate) struct Loadout<'a> {
    world: World<'a>,
    live: &'a Live,
    pub actor: Identity,
    pub contributors: u64,
}
impl<'a> Loadout<'a> {
    pub fn new(world: World<'a>, live: &'a Live, actor: Identity, contributors: u64) -> Self {
        Self {
            world,
            live,
            actor,
            contributors,
        }
    }
    pub fn wearer(&self) -> Option<Wearer<'_>> {
        if !self.actor.current(self.live) {
            return None;
        }
        self.actor.resolve(&self.world)
    }
    #[cfg(feature = "fx-trace")]
    pub fn frame(self) -> u64 {
        self.live.frame
    }
    #[cfg(feature = "fx-trace")]
    pub fn handle(self) -> Handle {
        self.actor.root.handle
    }
    pub fn world(self) -> World<'a> {
        self.world
    }
    pub fn revision(self) -> u64 {
        self.live.revision
    }
    pub fn wardrobe(self) -> bool {
        self.world
            .get(self.actor.root.handle, self.live.types.equipment)
            != 0
    }
    pub fn motion(self) -> bool {
        self.live.settings.motion
    }
    /// The resource identity changes on a cloth swap even where the entity is
    /// reused. Hashing the resolved part and mesh also covers asynchronous loads.
    pub fn fingerprint(
        self,
        ui: &ui::State,
        parts: &mut Vec<Recipient>,
        geo: &mut Geometry,
    ) -> Option<u64> {
        let Self { world: w, live, .. } = self;
        parts.clear();
        let actor = self.wearer()?;
        let (h, v) = (actor.id.root.handle, actor.root);
        let mut hash = DefaultHasher::new();
        let t = &live.types;
        let body = Recipient::body(actor.id);
        if let Some(s) = live.subjects.get(&h) {
            (
                s.scene.view,
                crate::visibility::evaluate_scene(&s.scene).permits_weapons,
            )
                .hash(&mut hash)
        }
        // Stance changes animate the frame. They must not project an earlier
        // cloth snapshot onto a crouched torso in a different coordinate space.
        (
            live.revision,
            self.contributors,
            actor.id,
            geo.observe(body, v),
            v.transform.scale.y.to_bits(),
        )
            .hash(&mut hash);
        if v.objects.count > 0 && v.resource != 0 {
            parts.push(body);
        }
        let equipment = t.equipment_data(w, h);
        equipment.is_some().hash(&mut hash);
        let Some(eq) = equipment else {
            return Some(hash.finish());
        };
        // Keep all sheath candidates at the head of the GPU request queue.
        let mut weapons = 0;
        for &slot in eq.keys() {
            let Some(s) = eq.slot(slot, 128) else {
                continue;
            };
            (slot, s.item, s.loaded).hash(&mut hash);
            for &part in s.parts() {
                part.hash(&mut hash);
                let Some(child) = w.displayed(part) else {
                    continue;
                };
                let display = Part::new(part, child);
                let observed = Recipient::slot(actor.id, slot, s.item, display);
                (observed, child.index >= 0, geo.observe(observed, child)).hash(&mut hash);
                if child.index >= 0 && child.resource != 0 {
                    let index = parts.len();
                    parts.push(observed);
                    if (3..=6).contains(&slot) {
                        parts.swap(weapons, index);
                        weapons += 1;
                    }
                }
                if (3..=6).contains(&slot)
                    && let Some(a) = v.link(child)
                {
                    (
                        a.target_index,
                        a.source_index,
                        a.target.id,
                        a.source.id,
                        a.target_type,
                        a.source_type,
                        t.hidden(w, part),
                        ui.masked_in_inventory(h, display),
                    )
                        .hash(&mut hash);
                }
            }
        }
        Some(hash.finish())
    }

    pub fn visit(
        self,
        ui: &ui::State,
        geometry: &Geometry,
        inventory: bool,
        mut visit: impl FnMut(Candidate),
    ) {
        let Self { world: w, live, .. } = self;
        let Some(actor) = self.wearer() else { return };
        let (h, v) = (actor.id.root.handle, actor.root);
        let Some(eq) = live.types.equipment_data(w, h) else {
            return;
        };
        let Some(parent) = v.skeleton() else { return };
        let original = w.ty("eoc::templates::OriginalTemplateComponent");
        for slot in 0..4 {
            let Some(entry) = eq.slot((slot + 3) as u8, 128) else {
                continue;
            };
            let family = {
                let id = template(w, entry.item, original, &live.types);
                let t = props::item_template(id);
                if t == 0 {
                    String::new()
                } else {
                    live.template_family(t)
                }
            };
            for &handle in entry.parts() {
                let Some(c) = w.displayed(handle) else {
                    continue;
                };
                let Some(a) = v.link(c) else { continue };
                let (part, Some(r)) = Part::sample(handle, c) else {
                    continue;
                };
                let Some(native) = Native::read(a, r, parent) else {
                    continue;
                };
                let target = a.target.text();
                let Some(suffix) = target.strip_prefix("Dummy_Sheath_") else {
                    continue;
                };
                let mask = inventory && ui.masked_in_inventory(h, part);
                if !mask && (live.types.hidden(w, handle) || c.index < 0) {
                    continue;
                }
                let Some(source) = bone_pose(r, a.source_index) else {
                    continue;
                };

                let id = AttachmentId {
                    actor: actor.id,
                    slot: slot as u8,
                    item: entry.item,
                    part,
                    native,
                };
                let recipient = id.recipient();
                let measured = geometry.measured(c, recipient);
                visit(Candidate {
                    resource: resource(c),
                    slot,
                    key: suffix.to_owned(),
                    rig: r.id.text(),
                    family: family.clone(),
                    source,
                    bounds: c.local_box,
                    mask,
                    mesh: measured.map(|(_, _, mesh)| mesh.clone()),
                    generation: measured.map(|(serial, _, _)| serial),
                    mount: Mount {
                        id,
                        lifetime: next_lifetime(),
                        installed: None,
                    },
                })
            }
        }
    }
}

pub(crate) struct Candidate {
    pub slot: usize,
    pub key: String,
    pub rig: String,
    pub family: String,
    pub resource: String,
    pub source: Pose,
    pub bounds: Bounds,
    pub mask: bool,
    pub mesh: Option<Mesh>,
    pub generation: Option<u64>,
    pub mount: Mount,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) struct AttachmentId {
    actor: Identity,
    slot: u8,
    item: Handle,
    part: Part,
    native: Native,
}
impl AttachmentId {
    fn belongs_to(self, item: Handle, parts: &[Handle]) -> bool {
        item == self.item && parts.contains(&self.part.handle)
    }

    fn recipient(self) -> Recipient {
        Recipient::slot(self.actor, self.slot + 3, self.item, self.part)
    }
    fn resolve<'a>(self, w: &'a World, live: &Live) -> Option<(&'a Visual, &'a Visual)> {
        if !self.actor.current(live) {
            return None;
        }
        self.parts(w, live)
    }

    // A preview can leave the roster before its exact native pair is detached.
    // A different active owner invalidates the previous restoration immediately.
    fn can_restore(self, live: &Live) -> bool {
        self.actor.world == live.world_generation
            && live
                .subjects
                .get(&self.actor.root.handle)
                .is_none_or(|s| s.owner == self.actor.owner)
    }

    fn parts<'a>(self, w: &'a World, live: &Live) -> Option<(&'a Visual, &'a Visual)> {
        if self.slot >= 4 || !valid(self.item) {
            return None;
        }
        let root = w
            .displayed(self.actor.root.handle)
            .filter(|v| self.actor.matches(v))?;
        let child = self.part.resolve(w)?;
        let row = live
            .types
            .equipment_data(*w, self.actor.root.handle)?
            .slot(self.slot + 3, 128)?;
        if !self.belongs_to(row.item, row.parts()) {
            return None;
        }
        Some((root, child))
    }
}

fn next_lifetime() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

struct Installed {
    sockets: Sockets,
    grant: fields::Grant,
}

impl Installed {
    fn restore(self, id: AttachmentId, w: World, live: &Live) -> bool {
        id.can_restore(live)
            && self.grant.current()
            && self.sockets.restore(|proof| {
                let (root, child) = id.parts(&w, live)?;
                proof.resolve(root, child)
            })
    }
}

/// The actor may leave the roster while a callback has no phase guard.
/// Keep its original reservation in this world until the next allowed
/// callback. No more attachments can be installed during the gap.
#[derive(Default)]
pub(crate) struct Restorations(RefCell<Vec<(AttachmentId, Installed)>>);

fn resume<T>(
    pending: &RefCell<Vec<(AttachmentId, T)>>,
    enabled: bool,
    mut restore: impl FnMut(AttachmentId, T),
) {
    if enabled {
        for (id, installed) in pending.borrow_mut().drain(..) {
            restore(id, installed);
        }
    }
}

impl Restorations {
    pub(crate) fn collect(&self, w: World, live: &Live) {
        resume(&self.0, w.shared_edits(), |id, installed| {
            installed.restore(id, w, live);
        });
    }
}

#[derive(Default)]
pub(crate) struct Mount {
    id: AttachmentId,
    lifetime: u64,
    installed: Option<Installed>,
}
impl Mount {
    #[cfg(test)]
    pub fn fixture(bone: i32) -> Self {
        Self {
            id: AttachmentId {
                native: Native::fixture(bone),
                ..Default::default()
            },
            ..Default::default()
        }
    }
    pub fn bone(&self) -> i32 {
        self.id.native.bone()
    }
    pub fn offset(&self) -> Vec3 {
        self.id.native.offset()
    }
    pub fn identity(&self) -> AttachmentId {
        self.id
    }
    pub fn inherit(&mut self, prior: &Self) {
        if prior.id == self.id {
            self.lifetime = prior.lifetime
        }
    }
    pub fn target(&self) -> PlacementTarget {
        let AttachmentId {
            actor: a,
            item,
            part: p,
            slot,
            ..
        } = self.id;
        a.placement(item, p, Placement::Weapon(slot), self.lifetime)
    }
    pub fn install(
        &mut self,
        loadout: Loadout<'_>,
        ordinal: usize,
        bone: i32,
        fitted_label: Option<&str>,
        pose: Transform,
        mask: bool,
    ) -> bool {
        if self.id.actor != loadout.actor || self.installed.is_some() {
            return false;
        }
        let label = if mask {
            format!("VE_Sheath_InventoryMask_{ordinal}")
        } else {
            format!("VE_Sheath_{}_{ordinal}", self.id.slot)
        };
        let target = fields::Target::Mount {
            parent: self.id.actor.root,
            child: self.id.part,
        };
        let Some(grant) = target.acquire().filter(fields::Grant::current) else {
            return false;
        };
        let Some(sockets) = self.id.native.install(
            || self.id.resolve(&loadout.world, loadout.live),
            bone,
            fitted_label,
            &label,
            pose,
            !mask && loadout.motion(),
        ) else {
            return false;
        };
        self.installed = Some(Installed { sockets, grant });
        true
    }
    pub fn restore(&mut self, w: World, live: &Live) -> bool {
        let Some(installed) = self.installed.take() else {
            return false;
        };
        if !w.shared_edits() {
            if self.id.can_restore(live) {
                live.restorations.0.borrow_mut().push((self.id, installed));
            }
            return false;
        }
        installed.restore(self.id, w, live)
    }
    pub fn release(&mut self, loadout: Loadout<'_>) -> bool {
        self.restore(loadout.world, loadout.live)
    }
    pub fn animate<'a>(
        &self,
        gear: &'a Loadout<'_>,
        pose: Transform,
        parent: Option<Pose>,
        scene: Option<&mut crate::occlusion::Scene>,
        #[cfg(feature = "fx-trace")] readback: Option<&mut Transform>,
        swing: impl FnOnce(Vec3) -> Option<Quat>,
    ) -> Option<Wearer<'a>> {
        if self.id.actor != gear.actor {
            return None;
        }
        let installed = self.installed.as_ref()?;
        // The movement callback receives a copy. Resolve the complete pair
        // only after it and the Host check have both returned.
        let proof = installed.sockets.proof;
        let lag = if proof.movable() {
            let part = self.id.part;
            let centre = gear
                .world
                .displayed(part.handle)
                .filter(|child| child.key() == part.model && child.index >= 0)?
                .world
                .centre();
            swing(centre)
        } else {
            None
        };
        if !installed.grant.current() {
            return None;
        }
        let (root, child) = self.id.resolve(&gear.world, gear.live)?;
        if child.index < 0 || gear.live.types.hidden(gear.world, self.id.part.handle) {
            return None;
        }
        let endpoints = proof.resolve(root, child)?;
        // The first animation event observes the currently held socket
        // after revalidating the grant, both models and both endpoints.
        #[cfg(feature = "fx-trace")]
        if let Some(observed) = readback {
            *observed = endpoints.pose();
        }
        endpoints.place(pose);
        if let Some(lag) = lag {
            endpoints.swing(lag)
        }
        if let Some(scene) = scene {
            scene.collect(|outfit| {
                Stowed::sample(self, *gear, proof, (root, child), pose, parent, outfit)
            })
        }
        Some(Wearer {
            id: self.id.actor,
            root,
        })
    }
    pub fn matches(&self, preview: Preview<'_>) -> bool {
        self.id.recipient() == preview.source
            && self.installed.as_ref().is_some_and(|s| {
                s.sockets
                    .proof
                    .resolve(preview.root, preview.child)
                    .is_some()
            })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Preview<'a> {
    source: Recipient,
    root: &'a Visual,
    target: &'a Visual,
    child: &'a Visual,
}
impl<'a> Preview<'a> {
    pub(in crate::engine) fn new(
        source: Recipient,
        root: &'a Visual,
        target: &'a Visual,
        child: &'a Visual,
    ) -> Self {
        Self {
            source,
            root,
            target,
            child,
        }
    }
    pub fn transfer(self, pose: impl Fn(PoseSource<'_>) -> Option<Pose>) -> Option<Transform> {
        let Self {
            root,
            target,
            child,
            ..
        } = self;
        let from = root.skeleton()?;
        let to = target.skeleton()?;
        if from.id != to.id {
            return None;
        }
        let scale = target.transform.scale.y / root.transform.scale.y;
        if !scale.is_finite() || scale <= 0. {
            return None;
        }
        let mut local = pose(PoseSource::new(root))?
            .inverse()
            .compose(child.transform.pose());
        local.position *= scale;
        let p = pose(PoseSource::preview(target, from, to))?.compose(local);
        Some(Transform {
            q: p.rotation,
            position: p.position,
            scale: child.transform.scale * scale,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_expired_loadout_issues_neither_a_fingerprint_nor_pending_meshes() {
        let actor = Identity {
            world: 7,
            owner: 45,
            root: Part {
                handle: 78,
                ..Default::default()
            },
        };
        let ui = ui::State::default();
        let mut geo = Geometry::default();
        for (world_generation, owner) in [(8, Some(45)), (7, None), (7, Some(46)), (7, Some(45))] {
            let mut live = Live {
                world_generation,
                ..Live::default()
            };
            if let Some(owner) = owner {
                live.subjects.insert(
                    78,
                    crate::runtime::Subject {
                        owner,
                        ..Default::default()
                    },
                );
            }
            // The last case retains both handles but has no displayed model.
            let gear = Loadout::new(World::default(), &live, actor, 1);
            let mut pending = vec![Recipient::body(actor)];
            assert_eq!(gear.fingerprint(&ui, &mut pending, &mut geo), None);
            assert!(pending.is_empty());
            assert!(gear.outfit(&geo, |_| true).is_none());
            gear.visit(&ui, &geo, false, |_| panic!("expired candidate"));
        }
    }
    fn mount(id: AttachmentId) -> Mount {
        Mount {
            id,
            lifetime: next_lifetime(),
            installed: None,
        }
    }
    fn token(m: &Mount) -> u64 {
        m.target().tokens(m.id.slot as usize).unwrap().generation
    }
    #[test]
    fn guard_loss_keeps_the_reservation_but_a_replacement_cannot_receive_the_restore() {
        let id = AttachmentId {
            part: Part {
                handle: 0x1e33,
                model: 40,
                rig: 90,
                ..Default::default()
            },
            item: 7,
            ..Default::default()
        };
        let peer = AttachmentId {
            part: Part {
                handle: 0x1e32,
                ..id.part
            },
            ..id
        };
        let replacement = Part {
            handle: 0x1e3d,
            rig: 91,
            ..id.part
        };
        let lease = std::rc::Rc::new(());
        let pending = RefCell::new(vec![(id, lease.clone()), (peer, lease.clone())]);
        resume(&pending, false, |_, _| panic!("unscoped edit"));
        assert_eq!(std::rc::Rc::strong_count(&lease), 3);
        let mut restored = Vec::new();
        resume(&pending, true, |saved, _| {
            if saved.belongs_to(7, &[replacement.handle, peer.part.handle]) {
                restored.push(saved.part.handle);
            }
        });
        assert_eq!(restored, [peer.part.handle]);
        assert_eq!(std::rc::Rc::strong_count(&lease), 1);
        assert!(!id.belongs_to(8, &[id.part.handle]));
        resume(&pending, true, |_, _| panic!("duplicate restore"));
    }

    #[test]
    fn an_owner_switch_during_guard_loss_expires_even_an_unchanged_physical_pair() {
        let actor = Identity {
            world: 7,
            owner: 11,
            root: Part {
                handle: 8,
                ..Default::default()
            },
        };
        let id = AttachmentId {
            actor,
            item: 9,
            part: Part {
                handle: 10,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut live = Live {
            world_generation: 7,
            ..Default::default()
        };
        live.subjects.insert(
            8,
            crate::runtime::Subject {
                owner: 11,
                ..Default::default()
            },
        );
        assert!(actor.current(&live));
        assert!(id.can_restore(&live));
        let lease = std::rc::Rc::new(());
        let pending = RefCell::new(vec![(id, lease.clone())]);
        resume(&pending, false, |_, _| panic!("missing phase"));
        live.subjects.get_mut(&8).unwrap().owner = 12;
        assert!(!actor.current(&live));
        resume(&pending, true, |saved, _| {
            assert!(saved.belongs_to(9, &[10]));
            assert!(!saved.can_restore(&live));
        });
        assert_eq!(std::rc::Rc::strong_count(&lease), 1);
        // Detaching a preview removes the application record before its
        // exact physical link can be restored. It cannot authorize animation.
        live.subjects.clear();
        assert!(!actor.current(&live));
        assert!(id.can_restore(&live));
        live.world_generation += 1;
        assert!(!id.can_restore(&live));
    }

    #[test]
    fn placement_generation_follows_only_the_restored_pair() {
        let actor = Identity {
            world: 1,
            owner: 3,
            root: Part {
                handle: 2,
                model: 4,
                resource: 5,
                scene: 6,
                rig: 7,
                skeleton: 8,
                bones: 9,
                count: 43,
            },
        };
        let part = Part {
            handle: 10,
            model: 11,
            resource: 12,
            scene: 6,
            rig: 13,
            skeleton: 14,
            bones: 15,
            count: 8,
        };
        let id = AttachmentId {
            actor,
            part,
            item: 16,
            slot: 1,
            native: Native::fixture(11),
        };
        // A replacement may inherit the same visual address and rig. Only
        // the observed part handle, slot and item identify a preview source.
        let preview = Recipient::slot(actor, 4, 16, part);
        assert!(preview == id.recipient());
        assert!(Recipient::slot(actor, 3, 16, part) != id.recipient());
        assert!(Recipient::slot(actor, 4, 15, part) != id.recipient());
        for changed in part.successors() {
            assert!(Recipient::slot(actor, 4, 16, changed) != id.recipient());
        }
        let first = mount(id);
        let mut again = mount(id);
        // Same addresses can reappear after an observed detachment.
        assert_ne!(token(&first), token(&again));
        again.inherit(&first);
        assert_eq!(token(&first), token(&again));
        let replaced = |id| {
            let mut b = mount(id);
            let generation = token(&b);
            b.inherit(&first);
            assert_eq!(token(&b), generation);
            assert_ne!(token(&b), token(&first));
        };
        for actor in [
            Identity { world: 11, ..actor },
            Identity { owner: 12, ..actor },
        ]
        .into_iter()
        .chain(
            actor
                .root
                .successors()
                .map(|root| Identity { root, ..actor }),
        ) {
            replaced(AttachmentId { actor, ..id })
        }
        for part in part.successors() {
            replaced(AttachmentId { part, ..id })
        }
        replaced(AttachmentId { slot: 2, ..id });
        replaced(AttachmentId { item: 17, ..id });
        replaced(AttachmentId {
            native: Native::fixture(12),
            ..id
        });
    }
}
