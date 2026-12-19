//! Callback-scoped views of equipment and posed models. Stored keys are
//! compared with a fresh lookup, never used to reconstruct a reference.
use crate::engine::*;

impl World<'_> {
    pub(in crate::engine) fn displayed(&self, entity: Handle) -> Option<&Visual> {
        unsafe { visual(*self, entity).as_ref() }
    }
    pub(in crate::engine) fn lit_prop(
        &self,
        entity: Handle,
        scene: usize,
        channel: u8,
    ) -> Option<&Visual> {
        let model = visual(*self, entity);
        unsafe {
            let child = model
                .as_mut()
                .filter(|v| v.resource != 0 && v.in_scene_or_loading(scene))?;
            child.inherit_light(channel);
            Some(child)
        }
    }
}
impl Visual {
    pub(in crate::engine) fn in_scene_or_loading(&self, scene: usize) -> bool {
        scene != 0 && (self.scene == scene || self.index < 0 && self.scene == 0)
    }
    pub(in crate::engine) fn key(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }
    pub(in crate::engine) fn rig_key(&self) -> usize {
        self.rig() as usize
    }
    pub(in crate::engine) fn skeleton(&self) -> Option<&Rig> {
        self.rig_sample().1
    }
    pub(super) fn rig_sample(&self) -> (usize, Option<&Rig>) {
        // The pointer and the checked table must come from the same slot.
        let rig = self.rig();
        (rig as usize, posed(rig).then(|| unsafe { &*rig }))
    }
    pub(in crate::engine) fn link(&self, part: &Visual) -> Option<Attachment> {
        unsafe { attachment(self, part.key(), None).as_ref().copied() }
    }
}
impl Rig {
    pub(in crate::engine) fn bone_label(&self, index: usize) -> Name {
        if index < self.count as usize {
            unsafe { self.bone_name(index) }
        } else {
            Name::default()
        }
    }
    pub(super) fn named_socket(&self, index: i32, name: Name) -> Option<Socket> {
        if index < 0 || !self.sockets.valid(4096) {
            return None;
        }
        unsafe {
            self.sockets
                .view()
                .get(index as usize)
                .filter(|s| s.name == name)
                .copied()
        }
    }
}
impl Equipment {
    pub(in crate::engine) fn keys(&self) -> &[u8] {
        unsafe { self.slots.keys.view() }
    }
    pub(in crate::engine) fn slot(&self, key: u8, limit: u32) -> Option<&EquipmentSlot> {
        unsafe {
            self.slots
                .find(key)
                .as_ref()
                .filter(|s| s.parts.valid(limit))
        }
    }
}
impl EquipmentSlot {
    pub(in crate::engine) fn parts(&self) -> &[Handle] {
        unsafe { self.parts.view() }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unbound_dummies_must_join_exactly_the_requested_scene() {
        let mut visual = Visual {
            index: -1,
            scene: 0,
            ..Default::default()
        };
        assert!(!visual.in_scene_or_loading(0));
        assert!(visual.in_scene_or_loading(42));
        visual.index = 0;
        assert!(!visual.in_scene_or_loading(42));
        visual.scene = 42;
        assert!(visual.in_scene_or_loading(42));
        assert!(!visual.in_scene_or_loading(43));
        visual.index = -1;
        assert!(!visual.in_scene_or_loading(43));
    }
}
