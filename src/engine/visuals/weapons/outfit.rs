//! Copy a coherent outfit and the selected bones before the solver runs.
//! Only the provider may borrow the rig, slots or render objects.
use super::{Loadout, Part, Recipient};
use crate::{
    engine::{Bounds, Pose, Transform, Visual, resource},
    geometry::{Geometry, Sample},
};
use glam::Vec3;
use std::collections::HashMap;

pub(crate) struct Layer {
    pub slot: Option<u8>,
    pub resource: String,
    pub transform: Transform,
    pub bounds: Bounds,
    pub sample: Option<Sample>,
}
impl Layer {
    fn capture(slot: Option<u8>, recipient: Recipient, v: &Visual, geo: &Geometry) -> Self {
        Self {
            slot,
            resource: resource(v),
            transform: v.transform,
            bounds: v.world,
            sample: geo.captured(v, recipient),
        }
    }
}
pub(crate) struct Outfit {
    pub rig: String,
    pub race: String,
    pub form: String,
    pub front: Vec3,
    pub scale: f32,
    pub width: f32,
    pub bones: HashMap<String, (i32, Pose)>,
    pub wardrobe: bool,
    pub armour: Option<(String, bool)>,
    pub waiting: bool,
    pub root: Layer,
    pub garments: Vec<Layer>,
}
impl Loadout<'_> {
    pub fn outfit(self, geo: &Geometry, select: impl Fn(&str) -> bool) -> Option<Outfit> {
        let actor = self.wearer()?;
        let w = self.world;
        let v = actor.root;
        let rig = v.skeleton()?;
        let h = actor.id.root.handle;
        let mut bones = HashMap::new();
        for i in 0..usize::from(rig.count) {
            let key = rig.bone_label(i).text();
            if select(&key)
                && let Some(pose) = actor.bone(i as i32)
            {
                bones.insert(key, (i as i32, pose));
            }
        }
        let t = &self.live.types;
        let mut snapshot = Outfit {
            rig: rig.id.text(),
            race: t.race_id(w, h),
            form: t.form(w, h),
            front: actor.front(),
            scale: actor.scale(),
            width: v.local_box.extent().x,
            bones,
            wardrobe: false,
            armour: None,
            waiting: false,
            root: Layer::capture(None, Recipient::body(actor.id), v, geo),
            garments: Vec::new(),
        };
        let Some(eq) = t.equipment_data(w, h) else {
            return Some(snapshot);
        };
        snapshot.wardrobe = true;
        for &key in eq.keys() {
            if (3..=6).contains(&key) {
                continue;
            }
            let Some(slot) = eq.slot(key, 128) else {
                continue;
            };
            if key == 1 {
                snapshot.waiting = slot.loaded == 0 || slot.parts().is_empty();
                snapshot.armour = Some(t.armour_info(w, slot.item));
            }
            for &part in slot.parts() {
                let Some(child) = w.displayed(part) else {
                    snapshot.waiting |= key == 1;
                    continue;
                };
                if std::ptr::eq(child, v)
                    || child.index < 0
                    || child.resource == 0
                    || child.transform.scale.min_element() <= 0.001
                {
                    continue;
                }
                let recipient = Recipient::slot(actor.id, key, slot.item, Part::new(part, child));
                snapshot
                    .garments
                    .push(Layer::capture(Some(key), recipient, child, geo));
            }
        }
        Some(snapshot)
    }
}
