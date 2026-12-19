//! Native client component bindings. Resolve component addresses each phase.
use super::*;
use crate::{runtime::Live, settings::WeaponSet, visibility::*};
pub(super) mod equipment_types;
pub(crate) use equipment_types::EquipmentTypes;
mod events;
mod rows;
pub(crate) use events::{Event, Step, register};
pub(crate) use rows::{Publication as SlotPublication, RowClaims, VisibilityEntry, VisibilityRows};
mod unsheath;
pub(crate) use unsheath::DrawState;

pub(crate) use super::visuals::slots::SlotVisual;

impl Types {
    pub(crate) fn lost_visibility(self, w: World, actor: Handle) -> bool {
        use ecs::ComponentState;
        matches!(
            w.component_state(actor, self.rows),
            Some(ComponentState::Absent | ComponentState::Expired)
        )
    }
}

macro_rules! components {
    ($($key:ident : $name:literal),* $(,)?)=>{
        #[derive(Clone,Copy,Debug)]
        pub struct Types {$(pub(super) $key:Id,)*}
        impl Default for Types {
            fn default()->Self{Self{$($key:INVALID_ID,)*}}
        }
        impl Types {
            fn bind(w:World)->Self{Self{$($key:w.ty($name),)*}}
        }
    }
}
components! {
    rows:"ecl::equipment::VisualsVisibilityStateComponent",
    equipment:"ecl::EquipmentVisualsComponent",
    desired:"ecl::equipment::VisualsDesiredStateComponent",
    visual:"ls::VisualComponent",
    owner:"eoc::inventory::OwnerComponent",
    container:"eoc::inventory::ContainerComponent",
    data:"eoc::inventory::DataComponent",
    uuid:"ls::uuid::Component",
    reserved:"eoc::user::ReservedForComponent",
    party:"eoc::party::MemberComponent",
    weapon_set:"eoc::WeaponSetComponent",
    armour_set:"eoc::armor_set::StateComponent",
    armour:"eoc::ArmorComponent",
    disabled:"eoc::DisabledEquipmentComponent",
    drawn:"eoc::unsheath::StateComponent",
    dummy:"ecl::dummy::DummyComponent",
    has_dummy:"ecl::dummy::HasDummyComponent",
    hidden_visual:"ecl::InvisibilityVisualComponent",
    dummy_state:"ecl::dummy::EquipmentVisualsStateComponent",
    dummy_drawn:"ecl::dummy::UnsheathComponent",
    mannequin:"ecl::PaperdollComponent",
    editor:"ecl::character_creation::DummyComponent",
    definition:"ecl::character_creation::DummyDefinitionComponent",
    timeline:"ecl::TLPreviewDummy",
    invisibility:"ecl::InvisibilityAttachmentComponent",
    custom_name:"eoc::CustomNameComponent",
    template_id:"eoc::GameObjectVisualComponent",
    race:"eoc::RaceComponent",
    stats:"eoc::DataComponent",
}
#[repr(C)]
struct VisualHiding {
    flags: u16,
    state: [u8; 2],
    slots: [u32; 2],
}
impl VisualHiding {
    fn views(&self) -> [bool; 2] {
        // Photo mode uses 0x400 for the original and 0x8000 for the
        // hidden dummy. Other fades continue to use their native opacity.
        self.slots.map(|bits| bits & (0x400 | 0x8000) == 0)
    }
}

fn current_dummy(
    actor: Handle,
    owner: Handle,
    linked: Option<Handle>,
    selected: Option<Handle>,
) -> bool {
    valid(actor)
        && valid(owner)
        && actor != owner
        && linked == Some(owner)
        && selected == Some(actor)
}

impl Live {
    #[cfg(feature = "fx-trace")]
    pub(crate) fn trace_photo(&self, w: World) {
        if !self.frame.is_multiple_of(30) {
            return;
        }
        for (&h, s) in &self.subjects {
            if s.scene.view == View::Photo && s.member {
                crate::log(format!(
                    "Photo frame={} owner={:x} dummy={h:x} original={:?} active={:?} position={:?}",
                    self.frame,
                    s.owner,
                    self.types.belt_views(w, s.owner, s.owner, View::World),
                    self.types.belt_views(w, h, s.owner, View::Photo),
                    w.displayed(h).map(|v| v.transform.position)
                ));
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct ActorSample<'a> {
    pub owner: Handle,
    pub uuid: String,
    pub profile: Option<actor::Profile<'a>>,
    pub view: View,
    pub preview_hides_weapons: bool,
    pub normal_armour: bool,
    pub active: WeaponSet,
    pub member: bool,
    pub npc: bool,
}

impl Types {
    pub(crate) fn sample<'a>(self, w: &'a World<'_>, h: Handle) -> ActorSample<'a> {
        let t = self;
        let mut s = ActorSample {
            owner: h,
            profile: actor::Profile::read(w.displayed(h)),
            ..Default::default()
        };
        unsafe {
            let dummy = field::<Handle>(w.get(h, t.dummy), 0);
            let paper = field::<Handle>(w.get(h, t.mannequin), 0);
            if valid(dummy) {
                s.owner = dummy;
                s.view = View::Photo;
                let mask = w.get(h, t.dummy_state);
                s.preview_hides_weapons = mask == 0 || field::<u32>(mask, 0) & 65536 != 0;
            } else if valid(paper) {
                s.owner = paper;
                s.view = View::Inventory;
            } else {
                let editor = field::<Handle>(w.get(h, t.editor), 0);
                if valid(editor) && w.size(t.definition) >= 0x1b0 {
                    let data = w.get(editor, t.definition);
                    if data != 0 && field::<Handle>(data, 0) == h {
                        s.owner = field(data, 0x1a8);
                        s.view = View::Editor;
                    }
                }
            }
            s.normal_armour = field::<u8>(w.get(h, t.armour_set), 0) == 0;
            let set = w.get(s.owner, t.weapon_set);
            s.active = if set == 0 {
                WeaponSet::Unknown
            } else {
                match field::<u8>(set, 0) {
                    0 => WeaponSet::Melee,
                    1 => WeaponSet::Ranged,
                    _ => WeaponSet::Unknown,
                }
            };
            s.member = w.get(s.owner, t.party) != 0;
            let user = w.get(s.owner, t.reserved);
            s.npc = user == 0 || field::<u32>(user, 0) >> 16 == 65535;
            // An ECS handle can survive replacement or removal of its UUID
            // component. Only a current value can select personal settings.
            if valid(s.owner)
                && w.size(t.uuid) >= size_of::<Guid>()
                && let Some(id) = w.component::<Guid>(s.owner, t.uuid).as_ref()
                && *id != Guid::default()
            {
                s.uuid = id.text();
            }
        }
        s
    }
}

impl Live {
    pub fn gear(&self, w: World, owner: Handle) -> [Handle; 4] {
        let t = self.types;
        let mut result = [0; 4];
        unsafe {
            let Some(inv) = w
                .component::<Inventory>(owner, t.owner)
                .as_ref()
                .filter(|i| i.inventories.valid(256))
            else {
                return result;
            };
            for &h in inv.inventories.view() {
                if field::<u8>(w.get(h, t.data), 0) != 1 {
                    continue;
                }
                let Some(c) = w
                    .component::<Container>(h, t.container)
                    .as_ref()
                    .filter(|c| c.valid(512))
                else {
                    continue;
                };
                for (i, slot) in result.iter_mut().enumerate() {
                    if let Some(item) = c.find(i as u16 + 3).as_ref()
                        && valid(item.item)
                        && w.get(item.item, t.disabled) == 0
                    {
                        *slot = item.item
                    }
                }
                break;
            }
        }
        result
    }
}

#[cfg(feature = "fx-trace")]
impl World<'_> {
    pub(crate) fn campaign(self) -> String {
        unsafe { field::<Name>(self.client, 0xd4).text() }
    }
}
impl Types {
    pub(crate) fn checked(w: World) -> Option<Self> {
        let t = Self::bind(w);
        ([
            w.size(t.rows),
            w.size(t.container),
            w.size(t.owner),
            w.size(t.equipment),
        ] == [72, 64, 24, 72])
        .then_some(t)
    }
    pub(crate) fn timeline_copy(self, w: World, h: Handle) -> bool {
        w.get(h, self.timeline) != 0
    }
    pub(crate) fn visit_standalone(self, w: World, mut callback: impl FnMut(Handle)) {
        w.each(self.owner, |h, _| {
            if self.standalone(w, h) {
                callback(h)
            }
        });
    }
    fn standalone(self, w: World, h: Handle) -> bool {
        let p = w.get(h, self.owner);
        let t = self;
        unsafe {
            let Some(inv) = (p as *const Inventory).as_ref() else {
                return false;
            };
            if !inv.inventories.valid(256)
                || inv.inventories.count < 2
                || w.get(h, t.rows) != 0
                || w.get(h, t.uuid) == 0
                || [t.timeline, t.mannequin, t.dummy, t.editor]
                    .iter()
                    .any(|&id| w.get(h, id) != 0)
            {
                return false;
            }
            let ptr = field::<usize>(w.get(h, t.visual), 0);
            let Some(root) = (ptr as *const Visual).as_ref() else {
                return false;
            };
            root.scene != 0 && root.index >= 0 && posed(root.rig())
        }
    }
    pub(crate) fn actor_label(self, w: World, h: Handle, party: bool) -> String {
        let t = self;
        let mut label = String::new();
        unsafe {
            if party && let Some(name) = w.component::<Name>(h, t.template_id).as_ref() {
                label = name.text()
            }
            if w.size(t.custom_name) == 24
                && let Some(custom) = w.component::<GameString>(h, t.custom_name).as_ref()
            {
                let value = custom.view();
                if !value.is_empty() {
                    label = value.to_string()
                }
            }
        }

        label
    }
    pub(crate) fn race_id(self, w: World, h: Handle) -> String {
        unsafe {
            w.component::<Guid>(h, self.race)
                .as_ref()
                .map(Guid::text)
                .unwrap_or_default()
        }
    }
    pub(crate) fn form(self, w: World, h: Handle) -> String {
        unsafe {
            w.component::<Name>(h, self.template_id)
                .as_ref()
                .map(Name::text)
                .unwrap_or_default()
        }
    }
    // A loaded character alone is insufficient evidence for the picker.
    pub(crate) fn selectable(self, w: World, h: Handle) -> bool {
        if w.size(self.hidden_visual) != size_of::<VisualHiding>()
            || self.hidden(w, h)
            || [self.dummy, self.editor, self.mannequin, self.timeline]
                .iter()
                .any(|&ty| w.get(h, ty) != 0)
        {
            return false;
        }
        let masks = w.component::<VisualHiding>(h, self.hidden_visual);
        if unsafe { masks.as_ref() }
            .is_some_and(|v| v.slots != [0; 2] || v.flags != 0 || v.state != [0; 2])
        {
            return false;
        }
        w.displayed(h).is_some_and(|v| {
            v.scene != 0 && v.index >= 0 && v.resource != 0 && v.skeleton().is_some()
        }) && crate::visibility::fade::selectable(w.fade_samples(h))
    }
    pub(crate) fn hidden(self, w: World, h: Handle) -> bool {
        unsafe { field::<u8>(w.get(h, self.invisibility), 0) != 0 }
    }
    pub(crate) fn belt_views(self, w: World, h: Handle, owner: Handle, view: View) -> [bool; 2] {
        use ecs::ComponentState;
        if view == View::Photo {
            let link = |entity: Handle, ty: Id| {
                if w.size(ty) < size_of::<Handle>() {
                    return None;
                }
                let ComponentState::Present(ptr) = w.component_state(entity, ty)? else {
                    return None;
                };
                Some(unsafe { field::<Handle>(ptr, 0) })
            };
            if !current_dummy(h, owner, link(h, self.dummy), link(owner, self.has_dummy)) {
                return [false; 2];
            }
        }
        if w.size(self.hidden_visual) != size_of::<VisualHiding>() {
            return [false; 2];
        }
        match w.component_state(h, self.hidden_visual) {
            Some(ComponentState::Absent) => [true; 2],
            Some(ComponentState::Present(ptr)) => unsafe {
                (&*(ptr as *const VisualHiding)).views()
            },
            Some(ComponentState::Expired) | None => [false; 2],
        }
    }
    pub(crate) fn armour_info(self, w: World, h: Handle) -> (String, bool) {
        let data = w.get(h, self.stats);
        unsafe {
            let name = if data != 0 && w.size(self.stats) >= 8 {
                field::<Name>(data, 4).text()
            } else {
                String::new()
            };
            (
                name,
                (10..=13).contains(&field::<i32>(w.get(h, self.armour), 0)),
            )
        }
    }
    pub(super) fn equipment_data(&self, w: World, h: Handle) -> Option<&Equipment> {
        unsafe {
            w.component::<Equipment>(h, self.equipment)
                .as_ref()
                .filter(|e| e.slots.valid(256))
        }
    }
    pub(crate) fn shield(self, w: World, h: Handle) -> bool {
        w.size(self.armour) > 13 && unsafe { field::<u8>(w.get(h, self.armour), 13) != 0 }
    }
}

#[cfg(test)]
mod photo_tests {
    use super::*;
    #[test]
    fn a_photo_dummy_must_still_be_the_selected_copy_of_that_owner() {
        assert!(current_dummy(3, 1, Some(1), Some(3)));
        assert!(!current_dummy(3, 1, Some(1), Some(4)));
        assert!(!current_dummy(3, 1, Some(2), Some(3)));
        assert!(!current_dummy(3, 1, Some(1), None));
        assert!(!current_dummy(3, 1, None, Some(3)));
        assert!(!current_dummy(1, 1, Some(1), Some(1)));
    }
    #[test]
    fn original_and_hidden_dummy_have_independent_camera_masks() {
        let mut m = VisualHiding {
            flags: 0,
            state: [1, 1],
            slots: [0x400, 0x400],
        };
        assert_eq!(m.views(), [false, false]);
        m.slots = [0, 0x8000];
        assert_eq!(m.views(), [true, false]);
        m.slots = [0x8400, 4];
        assert_eq!(m.views(), [false, true]);
    }
}
