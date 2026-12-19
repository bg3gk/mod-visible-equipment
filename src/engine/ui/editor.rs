//! The editor, inventory and timeline stream their own outfits. Add only a missing
//! model and transfer its fitted world pose through the matching source bone.
use super::{Record, State};
use crate::{
    engine::{ecs::ComponentState, *},
    equipment::previews::{self, Parts, relative},
    runtime::{Live, Subject},
    visibility::View,
};
use glam::Mat4;
use previews::copies::{CopySlot, Placement, Provider, Retired};

use crate::engine::actor::{Identity, Part, Wearer};

#[derive(Default)]
pub(super) struct CopyModel(CopySlot<Source, props::Private, Part>);
#[derive(Copy, Clone, PartialEq, Eq, Hash)]
struct Source {
    owner: Identity,
    preview: Identity,
    view: View,
    slot: u8,
    item: Handle,
    name: Name,
    original: Option<Name>,
    part: Part,
    sockets: [(Name, i32, u8); 2],
    anchor: Anchor,
}
#[derive(Copy, Clone)]
struct Target {
    source: Source,
    transform: Transform,
}
fn sockets(link: Attachment) -> [(Name, i32, u8); 2] {
    [
        (link.source, link.source_index, link.source_type),
        (link.target, link.target_index, link.target_type),
    ]
}

fn matrix(t: Transform) -> Mat4 {
    Mat4::from_scale_rotation_translation(t.scale, t.q, t.position)
}
fn bone(rig: &Rig, index: i16) -> Option<Mat4> {
    let get: unsafe extern "system" fn(*const Rig, i16, *mut Mat4) -> u8 =
        unsafe { std::mem::transmute(at(build().pose)) };
    let mut mat = Mat4::IDENTITY;
    (unsafe { get(rig, index, &mut mat) } != 0 && mat.is_finite()).then_some(mat)
}
// A private socket can keep its name and index while switching bones.
// Bind the pose to the source bone that actually supplied the transform.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Anchor {
    bone: i16,
    label: Name,
    socket: Option<Name>,
}

impl Anchor {
    fn read(rig: &Rig, link: Attachment) -> Option<Self> {
        let index = usize::try_from(link.target_index).ok()?;
        let (bone, socket) = match link.target_type {
            1 => (i16::try_from(index).ok()?, None),
            2 if rig.sockets.valid(4096) => {
                let s = unsafe { rig.sockets.view().get(index)? };
                (s.bone, Some(s.name))
            }
            _ => return None,
        };
        let label = rig.bone_label(usize::try_from(bone).ok()?);
        (label != Name::default()).then_some(Self {
            bone,
            label,
            socket,
        })
    }
}

fn transfer(src: &Visual, dst: &Visual, child: &Visual, anchor: Anchor) -> Option<Transform> {
    let from = src.skeleton()?;
    let to = dst.skeleton()?;
    let target = actor::corresponding_bone(from, to, anchor.bone as usize)?;
    let parent = matrix(src.transform) * bone(from, anchor.bone)?;
    let new_parent = matrix(dst.transform) * bone(to, target as i16)?;
    relative(parent, new_parent, matrix(child.transform))
}
// After a set change the mannequin can keep an item ID long after
// unloading its visual. A pending load, an attached model or an explicit
// hide owns the slot. The stale ID alone does not.
fn native_owns(slot: &EquipmentSlot, part_owned: impl FnMut(Handle) -> bool) -> bool {
    slot.request != 0
        || !slot.parts.valid(128)
        || unsafe { slot.parts.view() }.iter().copied().any(part_owned)
}

fn vacant(w: World, live: &Live, h: Handle, dst: &Visual, slot: u8) -> bool {
    let Some(shown) = live.types.equipment_data(w, h) else {
        return false;
    };
    let Some(row) = (unsafe { shown.slots.find(slot).as_ref() }) else {
        return true;
    };
    !native_owns(row, |part| {
        if !valid(part) {
            return false;
        }
        let mask = match w.component_state(part, live.types.invisibility) {
            Some(ComponentState::Expired) => return false,
            Some(ComponentState::Absent) => Some(0),
            Some(ComponentState::Present(ptr)) if w.size(live.types.invisibility) == 1 => {
                Some(unsafe { *(ptr as *const u8) })
            }
            _ => None,
        };
        previews::reserved(mask.map(|m| m != 0), || {
            match super::visibility::member(&w, dst, part) {
                Ok(v) => dst.link(v).is_some(),
                Err(gap) => gap.uncertain(),
            }
        })
    })
}

fn templates(
    w: World,
    item: Handle,
    template_id: Id,
    original: Id,
) -> Option<(Name, Option<Name>)> {
    let read = |id| unsafe {
        w.component::<Name>(item, id)
            .as_ref()
            .copied()
            .filter(|x| x.id != u32::MAX)
    };
    let fallback = read(original);
    let name = read(template_id).or(fallback)?;
    Some((name, fallback.filter(|&other| other != name)))
}

impl Source {
    // Several actors can share a model resource. A private visual itself
    // must be distinct from both actors and the source equipment part.
    fn independent(self, child: Part) -> bool {
        child.handle != self.item
            && [self.owner.root, self.preview.root, self.part]
                .iter()
                .all(|part| part.handle != child.handle && part.model != child.model)
    }

    /// Allocating a preview dummy can move the source component. Re-read the
    /// current actor, slot, source model and link before touching our child.
    fn current(self, w: World, live: &Live) -> Option<u8> {
        if self.preview.world != live.world_generation || self.owner.world != live.world_generation
        {
            return None;
        }
        let dst = w.displayed(self.preview.root.handle)?;
        let src = w.displayed(self.owner.root.handle)?;
        if !self.preview.matches(dst)
            || !self.owner.matches(src)
            || dst.index < 0
            || !vacant(w, live, self.preview.root.handle, dst, self.slot)
        {
            return None;
        }
        let row = live
            .types
            .equipment_data(w, self.owner.root.handle)?
            .slot(self.slot, 128)?;
        if row.item != self.item
            || row.loaded == 0
            || row.has_data == 0
            || !row.parts().contains(&self.part.handle)
            || templates(
                w,
                self.item,
                live.types.template_id,
                w.ty("eoc::templates::OriginalTemplateComponent"),
            )? != (self.name, self.original)
        {
            return None;
        }
        let child = self.part.resolve(&w)?;
        let link = src.link(child)?;
        (sockets(link) == self.sockets && Anchor::read(src.skeleton()?, link)? == self.anchor)
            .then_some(dst.light_channel)
    }
}
fn targets(
    w: World,
    live: &Live,
    h: Handle,
    actor: &Subject,
    equipment: &crate::equipment::State,
    plan: &super::visibility::Plan,
) -> [Option<Target>; 4] {
    let mut out = [None; 4];
    let selections = previews::copies(actor, plan.choices, plan.missing);
    if !valid(actor.owner) || h == actor.owner || selections == [Parts::None; 4] {
        return out;
    }
    let Some(dst) = w.displayed(h) else {
        return out;
    };
    if dst.scene == 0
        || dst.index < 0
        || dst.skeleton().is_none()
        || unsafe { field::<u8>(dst.rig_key(), 0x38) } == 0
    {
        return out;
    }
    let Some(src) = w.displayed(actor.owner).filter(|v| v.skeleton().is_some()) else {
        return out;
    };
    if std::ptr::eq(src, dst) {
        return out;
    }
    let Some(equipped) = live.types.equipment_data(w, actor.owner) else {
        return out;
    };
    let original = w.ty("eoc::templates::OriginalTemplateComponent");
    let preview = Wearer::new(live, h, actor.owner, dst).identity();
    let owner = Wearer::new(live, actor.owner, actor.owner, src).identity();
    for (i, target) in out.iter_mut().enumerate() {
        let selection = selections[i];
        let key = i as u8 + 3;
        if selection == Parts::None || !vacant(w, live, h, dst, key) {
            continue;
        }
        let Some(row) = equipped.slot(key, 128) else {
            continue;
        };
        let item = row.item;
        if !valid(item) || item != plan.items[i] || row.loaded == 0 || row.has_data == 0 {
            continue;
        }
        let Some((name, fallback)) = templates(w, item, live.types.template_id, original) else {
            continue;
        };
        for &handle in row.parts() {
            let Some(child) = w.displayed(handle) else {
                continue;
            };
            if std::ptr::eq(child, src) || std::ptr::eq(child, dst) {
                continue;
            }
            let Some(link) = src.link(child) else {
                continue;
            };
            if !selection.accepts(link.target.text().contains("Sheath")) {
                continue;
            }
            let Some(anchor) = src.skeleton().and_then(|r| Anchor::read(r, link)) else {
                continue;
            };
            let part = Part::new(handle, child);
            let source = crate::geometry::Recipient::slot(owner, key, item, part);
            if let Some(transform) = equipment
                .preview_pose(actor.owner, weapons::Preview::new(source, src, dst, child))
                .or_else(|| transfer(src, dst, child, anchor))
            {
                *target = Some(Target {
                    source: Source {
                        owner,
                        preview,
                        view: actor.scene.view,
                        slot: key,
                        item,
                        name,
                        original: fallback,
                        part,
                        sockets: sockets(link),
                        anchor,
                    },
                    transform,
                });
                break;
            }
        }
    }
    out
}

fn published(expected: Part, observed: &Visual) -> bool {
    observed.index >= 0
        && observed.resource != 0
        && observed.scene != 0
        && Part::new(expected.handle, observed) == expected
}

impl CopyModel {
    pub(super) fn observed(&self, w: World, live: &Live, item: Handle) -> Option<SlotVisual> {
        let (source, copy, child) = self.0.observed()?;
        if source.item != item
            || copy.present(w) != Some(true)
            || source.current(w, live).is_none()
            || !published(child, w.displayed(child.handle)?)
        {
            return None;
        }
        Some(SlotVisual::private(
            source.preview,
            source,
            Some((child, copy.allocation)),
        ))
    }
}

struct Writer<'a> {
    state: &'a mut State,
    w: World<'a>,
    live: &'a Live,
}
impl Writer<'_> {
    fn candidate(&self, source: Source, copy: &props::Private) -> Placement<(Part, u8)> {
        match copy.present(self.w) {
            None => return Ok(None),
            Some(false) => return Err(Retired),
            Some(true) => {}
        }
        let light = source.current(self.w, self.live).ok_or(Retired)?;
        let Some(v) = self.w.displayed(copy.handle).filter(|v| v.resource != 0) else {
            return Ok(None);
        };
        let scene = source.preview.root.scene;
        if !v.in_scene_or_loading(scene) {
            return Err(Retired);
        }
        // A loading visual can acquire its scene during placement.
        let part = Part {
            scene,
            ..Part::new(copy.handle, v)
        };
        Ok(source.independent(part).then_some((part, light)))
    }
}

impl Provider<Source, props::Private, Part> for Writer<'_> {
    fn create(&mut self, source: Source) -> Option<props::Private> {
        let scene = source.preview.root.scene;
        source.current(self.w, self.live)?;
        let copy = props::Private::spawn(self.w, source.name, scene).or_else(|| {
            let fallback = source.original?;
            source.current(self.w, self.live)?;
            props::Private::spawn(self.w, fallback, scene)
        })?;
        #[cfg(feature = "fx-trace")]
        crate::log(format!(
            "{:?} slot={} prop={:x} allocation={} world={} actor={:x} item={:x}",
            source.view,
            source.slot,
            copy.handle,
            copy.allocation,
            source.preview.world,
            source.preview.root.handle,
            source.item
        ));
        Some(copy)
    }
    fn place(
        &mut self,
        source: Source,
        copy: &props::Private,
        last: Option<Part>,
        transform: Transform,
    ) -> Placement<Part> {
        let w = self.w;
        let Some((child, mut light)) = self.candidate(source, copy)? else {
            return Ok(None);
        };
        if last.is_some_and(|id| id != child) {
            self.state.release_fade(w, copy.handle);
            // The withdrawal can change either side of the attachment.
            let Some((fresh, channel)) = self.candidate(source, copy)? else {
                return Ok(None);
            };
            if fresh != child {
                return Ok(None);
            }
            light = channel;
        }
        if w.lit_prop(copy.handle, child.scene, light).is_none()
            || !props::place(w, copy.handle, child.scene, transform)
        {
            return Ok(None);
        }
        match copy.present(w) {
            None => return Ok(None),
            Some(false) => return Err(Retired),
            Some(true) => {}
        }
        source.current(w, self.live).ok_or(Retired)?;
        if !w
            .displayed(child.handle)
            .is_some_and(|v| published(child, v))
        {
            return Ok(None);
        }
        self.state.sync_fade(
            w,
            copy.handle,
            source.preview.root.handle,
            source.view == View::Timeline,
        );
        Ok(Some(child))
    }
    fn retire(&mut self, source: Source, copy: props::Private) {
        self.state.retire_copy(self.w, source, copy);
    }
}

impl State {
    pub(super) fn clear_copies(&mut self, w: World, record: &mut Record) {
        for model in &mut record.copies {
            if let Some((source, copy)) = model.0.take() {
                self.retire_copy(w, source, copy);
            }
        }
    }
    fn retire_copy(&mut self, w: World, source: Source, copy: props::Private) {
        if copy.present(w) == Some(true) {
            self.release_fade(w, copy.handle);
        }
        self.retiring.release(w, source.preview.world, copy)
    }
    pub(super) fn preview_copies(
        &mut self,
        w: World,
        live: &Live,
        h: Handle,
        record: &mut Record,
        actor: &Subject,
        equipment: &crate::equipment::State,
    ) {
        let targets = targets(w, live, h, actor, equipment, &record.plan);
        let mut writer = Writer {
            state: self,
            w,
            live,
        };
        for (model, target) in record.copies.iter_mut().zip(targets) {
            model
                .0
                .update(target.map(|t| (t.source, t.transform)), &mut writer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_detached_visual_cannot_confirm_a_private_copy() {
        let mut visual = Visual {
            resource: 42,
            scene: 12,
            ..Default::default()
        };
        let child = Part::new(9, &visual);
        assert!(published(child, &visual));
        visual.index = -1;
        assert!(!published(child, &visual));
        visual.index = 0;
        visual.resource += 1;
        assert!(!published(child, &visual));
    }
    fn source() -> Source {
        Source {
            owner: Identity {
                root: Part {
                    handle: 10,
                    model: 31,
                    ..Default::default()
                },
                world: 1,
                ..Default::default()
            },
            preview: Identity {
                root: Part {
                    handle: 11,
                    model: 32,
                    ..Default::default()
                },
                owner: 10,
                world: 1,
            },
            view: View::Inventory,
            slot: 3,
            item: 23,
            name: Name { id: 5 },
            original: None,
            part: Part {
                handle: 67,
                model: 33,
                resource: 41,
                ..Default::default()
            },
            sockets: sockets(Attachment::default()),
            anchor: Anchor::default(),
        }
    }
    #[test]
    fn moving_a_socket_to_another_bone_invalidates_a_prepared_copy() {
        let mut bones = [
            Bone {
                name: Name { id: 17 },
                parent: -1,
            },
            Bone {
                name: Name { id: 18 },
                parent: 0,
            },
        ];
        let mut socket = Socket {
            name: Name { id: 10 },
            ..Default::default()
        };
        let rig = Rig {
            count: 2,
            bones: bones.as_mut_ptr(),
            sockets: Array {
                count: 1,
                capacity: 1,
                data: &raw mut socket,
            },
            ..unsafe { std::mem::zeroed() }
        };
        let link = Attachment {
            target: socket.name,
            target_type: 2,
            ..Default::default()
        };
        let before = Source {
            anchor: Anchor::read(&rig, link).unwrap(),
            ..source()
        };
        socket.bone = 1;
        let rebound = Source {
            anchor: Anchor::read(&rig, link).unwrap(),
            ..before
        };
        assert_eq!(rebound.anchor.bone, socket.bone);
        assert!(before != rebound);
        bones[1].name = Name { id: 19 };
        let relabeled = Anchor::read(&rig, link).unwrap();
        assert_eq!(relabeled.label, bones[1].name);
        assert!(rebound.anchor != relabeled);
        socket.bone = -1;
        std::hint::black_box(socket.bone);
        assert!(Anchor::read(&rig, link).is_none());
    }

    #[test]
    fn shared_resources_are_valid_but_aliasing_an_actor_or_item_is_not() {
        let source = source();
        let child = Part {
            handle: 68,
            model: 34,
            ..source.part
        };
        assert!(source.independent(child));
        for part in [source.owner.root, source.preview.root, source.part] {
            assert!(!source.independent(Part {
                handle: part.handle,
                ..child
            }));
            assert!(!source.independent(Part {
                model: part.model,
                ..child
            }));
        }
        assert!(!source.independent(Part {
            handle: source.item,
            ..child
        }));
    }
    #[test]
    fn one_changed_member_expires_the_copy() {
        let source = source();
        let mut changed = source;
        changed.sockets[0].1 = 3;
        for successor in [
            changed,
            Source {
                owner: Identity {
                    root: Part {
                        bones: 9,
                        ..source.owner.root
                    },
                    ..source.owner
                },
                ..source
            },
            Source {
                preview: Identity {
                    root: Part {
                        skeleton: 42,
                        ..source.preview.root
                    },
                    ..source.preview
                },
                ..source
            },
            Source {
                part: Part {
                    resource: 42,
                    ..source.part
                },
                ..source
            },
            Source {
                view: View::Editor,
                ..source
            },
            Source { item: 24, ..source },
            Source { slot: 4, ..source },
        ] {
            assert!(successor != source);
        }
    }
    #[test]
    fn stale_inventory_item_does_not_block_sheathed_copy() {
        let mut parts = [123u64];
        let mut slot = EquipmentSlot {
            item: 42,
            parts: Array {
                data: parts.as_mut_ptr(),
                capacity: 1,
                count: 1,
            },
            request: 0,
            visual_data: [0; 0x58],
            has_data: 0,
            padding: [0; 7],
            loaded: 0,
        };
        assert!(!native_owns(&slot, |_| false));
        assert!(native_owns(&slot, |_| previews::reserved(
            None,
            || unreachable!()
        )));
        assert!(native_owns(&slot, |_| previews::reserved(
            Some(true),
            || unreachable!()
        )));
        assert!(native_owns(&slot, |_| previews::reserved(
            Some(false),
            || true
        )));
        assert!(!native_owns(&slot, |_| previews::reserved(
            Some(false),
            || false
        )));
        assert!(native_owns(&slot, |p| p == 123));
        slot.parts = Array::default();
        assert!(!native_owns(&slot, |_| true));
        slot.request = 1;
        assert!(native_owns(&slot, |_| false));
    }
}
