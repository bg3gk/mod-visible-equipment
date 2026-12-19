//! Read the source wardrobe and the displayed role without changing
//! either. A private preview model can only fill a vacant inactive slot.
use crate::{
    engine::{ecs::ComponentState, *},
    equipment::previews,
    runtime::Live,
};

#[repr(C)]
#[derive(Clone, Copy)]
struct Request {
    templates: [u8; 16],
    bone: Name,
    parameters: [u8; 52],
    item: Handle,
    flags: [u8; 8],
}
type Desired = Table<u8, Request>;
const _: () = {
    assert!(size_of::<Request>() == 0x58);
    assert!(std::mem::offset_of!(Request, item) == 0x48);
};

pub(super) fn read(
    w: World,
    live: &Live,
    h: Handle,
    owner: Handle,
    gear: [Handle; 4],
) -> Option<(bool, [previews::Slot; 4])> {
    let ty = live.types.desired;
    if ty == INVALID_ID
        || w.size(ty) != size_of::<Desired>()
        || !matches!(w.component_state(h, ty), Some(ComponentState::Absent))
    {
        return None;
    }
    let eq = live.types.equipment_data(w, h)?;
    let src =
        (unsafe { w.component::<Desired>(owner, ty).as_ref() }).filter(|map| map.valid(256))?;
    let ready = eq.keys().iter().all(|&key| {
        eq.slot(key, 128)
            .is_some_and(|slot| slot.loaded != 0 || slot.request == 0)
    });
    let slots = std::array::from_fn(|i| {
        let key = i as u8 + 3;
        let item = gear[i];
        previews::Slot {
            equipped: valid(item),
            present: eq.slot(key, 128).is_some_and(|s| valid(s.item)),
            matching_request: valid(item)
                && unsafe { src.find(key).as_ref() }
                    .is_some_and(|r| r.item == item && !r.bone.text().is_empty()),
        }
    });
    Some((ready, slots))
}
