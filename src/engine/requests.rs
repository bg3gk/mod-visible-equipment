//! Write only through the issuing thread's native command buffer. The engine
//! owns those allocations and applies changes at the end of the ECS batch.

use super::{
    Array, Handle, INVALID_ID, Id, World, abi,
    actor::Part,
    discovery::{Discovery, FADES, MASK},
    ecs::ComponentState,
    model, session,
};
use std::mem::{offset_of, transmute};
use std::sync::Mutex;

#[repr(C)]
#[derive(Copy, Clone)]
struct Layout {
    shift: u16,
    pages: u16,
}
impl Layout {
    // All pages live in the current thread's command buffer. Copy out small
    // values rather than borrowing a command across a native callback.
    fn get<T: Copy>(self, table: *const *const T, i: u32) -> Option<T> {
        if table.is_null() || self.shift > 30 || i >> self.shift >= u32::from(self.pages) {
            return None;
        }
        let page = unsafe { *table.add((i >> self.shift) as usize) };
        if page.is_null() {
            return None;
        }
        Some(unsafe { *page.add((i & ((1 << self.shift) - 1)) as usize) })
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
struct Change {
    target: u32,
    reserved: u16,
    ty: Id,
}
#[repr(C)]
#[derive(Copy, Clone)]
struct Changes {
    allocator: usize,
    rows: *const *const Change,
    layout: Layout,
    count: u32,
    groups: [u64; 2],
    flags: u8,
}
#[repr(C)]
struct Commands {
    handles: usize,
    allocator: usize,
    map_allocator: usize,
    hashes: *const *const i32,
    next: *const *const i32,
    keys: *const *const Handle,
    buckets: Layout,
    entries: Layout,
    bucket_count: u32,
    entry_count: u32,
    changes_allocator: usize,
    changes: *const *const Changes,
    values: Layout,
    value_count: u32,
    pools: [u8; 0x68],
}
const _: () = {
    assert!(size_of::<Changes>() == 0x30 && size_of::<Commands>() == 0xc0);
    assert!(offset_of!(Commands, changes) == 0x48);
};

impl Commands {
    fn available(&self, h: Handle, ty: Id) -> bool {
        if self.allocator == 0 || self.entry_count != self.value_count || self.entry_count > 1 << 20
        {
            return false;
        }
        if self.entry_count == 0 {
            return true;
        }
        if self.bucket_count == 0 {
            return false;
        }
        let mut entry = self
            .buckets
            .get(self.hashes, (h % u64::from(self.bucket_count)) as u32);
        for _ in 0..self.entry_count {
            let Some(i) = entry else { return false };
            if i < 0 {
                return true;
            }
            let i = i as u32;
            if i >= self.entry_count {
                return false;
            }
            let Some(key) = self.entries.get(self.keys, i) else {
                return false;
            };
            if key == h {
                let Some(change) = self.values.get(self.changes, i) else {
                    return false;
                };
                if change.flags & 0x1a != 0 || change.count > 4096 {
                    return false;
                }
                return (0..change.count).all(|j| {
                    change
                        .layout
                        .get(change.rows, j)
                        .is_some_and(|c| c.ty != ty)
                });
            }
            entry = self.entries.get(self.next, i);
        }
        // Reject out-of-range indices, incomplete tables and cycles.
        entry.is_some_and(|i| i < 0)
    }
}

#[derive(Copy, Clone)]
enum Kind {
    Mask,
    Fade(usize),
}

impl World<'_> {
    fn commands(self, h: Handle, ty: Id, api: &Discovery) -> Option<(usize, Kind)> {
        if api.thread_index == 0 || ty == INVALID_ID || !session::owns_callback(self) {
            return None;
        }
        let kind = if ty == self.ty(MASK) {
            if self.size(ty) != 1 || model(self, h) == 0 {
                return None;
            }
            Kind::Mask
        } else {
            let i = FADES.iter().position(|name| self.ty(name) == ty)?;
            if self.size(ty) != 8
                || self.get(h, self.ty("ecl::TLPreviewDummy")) == 0
                || model(self, h) == 0
            {
                return None;
            }
            Kind::Fade(i)
        };
        let buffers = unsafe { &*((self.ptr + 0x170) as *const Array<Commands>) };
        if buffers.count == 0
            || buffers.count > 64
            || buffers.count > buffers.capacity
            || buffers.data.is_null()
        {
            return None;
        }
        let thread: unsafe extern "system" fn() -> u32 = unsafe { transmute(api.thread_index) };
        let idx = unsafe { thread() };
        if idx >= buffers.count {
            return None;
        }
        let ptr = unsafe { buffers.data.add(idx as usize) };
        unsafe { &*ptr }
            .available(h, ty)
            .then_some((ptr as usize, kind))
    }

    /// Do not overwrite a field already scheduled for replacement or removal
    /// in the current ECS command buffer.
    pub(super) fn mask_available(self, h: Handle, ty: Id) -> bool {
        abi::api().is_some_and(|api| matches!(self.commands(h, ty, api), Some((_, Kind::Mask))))
    }

    /// Returns a writable native payload valid until this callback ends.
    /// No arbitrary component creation or replacement is permitted.
    pub(super) fn create(self, h: Handle, ty: Id) -> usize {
        let Some(api) = abi::api() else { return 0 };
        let Some((_, kind)) = self.commands(h, ty, api) else {
            return 0;
        };
        if self.component_state(h, ty) != Some(ComponentState::Absent) {
            return 0;
        }
        let Ok(mut requests) = REQUESTS.try_lock() else {
            return 0;
        };
        let constructor = if let Kind::Fade(i) = kind {
            api.create_fade[i]
        } else {
            api.create_mask
        };
        if constructor == 0 {
            return 0;
        }
        let Some(visual) = self.displayed(h).map(|v| Part::new(h, v)) else {
            return 0;
        };
        let Some(mask) = mask_slot(&mut requests[..], h, ty, |entity| {
            matches!(
                self.component_state(entity, self.ty("ls::VisualComponent")),
                Some(ComponentState::Absent | ComponentState::Expired)
            )
        }) else {
            return 0;
        };
        let create: unsafe extern "system" fn(*const usize, *const Handle) -> usize =
            unsafe { transmute(constructor) };
        let payload = unsafe { create(&self.ptr, &h) };
        if payload != 0 {
            *mask = Mask {
                visual: Some(visual),
                ty,
            }
        }
        payload
    }

    /// Remove only components whose origin and current contents still agree
    /// with the receipt issued by this mod. Leave replacements untouched.
    pub(super) fn remove(self, h: Handle, ty: Id) -> bool {
        let Some(api) = abi::api() else { return false };
        let Some((commands, kind)) = self.commands(h, ty, api) else {
            return false;
        };
        let Some(ComponentState::Present(payload)) = self.component_state(h, ty) else {
            return false;
        };
        if api.remove_component == 0 {
            return false;
        }
        let Ok(mut requests) = REQUESTS.try_lock() else {
            return false;
        };
        let remove: unsafe extern "system" fn(usize, Id, Handle) =
            unsafe { transmute(api.remove_component) };
        let untouched = unsafe {
            if matches!(kind, Kind::Fade(_)) {
                (payload as *const f32).read_unaligned() == 1.0
            } else {
                *(payload as *const u8) == 0
            }
        };
        if !untouched {
            return false;
        }
        let Some(visual) = self.displayed(h).map(|v| Part::new(h, v)) else {
            return false;
        };
        let Some(mask) = requests
            .iter_mut()
            .find(|m| m.ty == ty && m.visual == Some(visual))
        else {
            return false;
        };
        unsafe { remove(commands, ty, h) };
        *mask = Mask::default();
        true
    }
}

#[derive(Default, Copy, Clone)]
struct Mask {
    visual: Option<Part>,
    ty: Id,
}

// Replace the previous claim before taking a vacant slot. A reused handle
// must never leave two receipts for one component, even after a rig rebuild.
fn mask_slot(
    masks: &mut [Mask],
    h: Handle,
    ty: Id,
    mut retired: impl FnMut(Handle) -> bool,
) -> Option<&mut Mask> {
    let index = masks
        .iter()
        .position(|m| m.ty == ty && m.visual.is_some_and(|v| v.handle == h))
        .or_else(|| masks.iter().position(|m| m.visual.is_none()))
        .or_else(|| {
            masks
                .iter()
                .position(|m| m.visual.is_some_and(|v| retired(v.handle)))
        })?;
    masks.get_mut(index)
}
static REQUESTS: Mutex<[Mask; 256]> = Mutex::new(
    [Mask {
        visual: None,
        ty: INVALID_ID,
    }; 256],
);

pub(super) fn clear() {
    REQUESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fill(Mask::default());
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mask_receipts_are_unique_even_after_reusing_a_handle() {
        let previous = Part {
            handle: 19,
            model: 23,
            bones: 14,
            ..Default::default()
        };
        let next = Part {
            bones: 15,
            ..previous
        };
        let mut masks = [
            Mask::default(),
            Mask {
                visual: Some(previous),
                ty: 26,
            },
        ];
        let slot = mask_slot(&mut masks, previous.handle, 26, |_| unreachable!()).unwrap();
        assert!(slot.visual == Some(previous));
        slot.visual = Some(next);
        assert!(masks.iter().all(|m| m.visual != Some(previous)));
        *mask_slot(&mut masks, previous.handle, 27, |_| false).unwrap() = Mask {
            visual: Some(next),
            ty: 27,
        };
        assert!(mask_slot(&mut masks, 20, 26, |_| false).is_none());
        assert!(mask_slot(&mut masks, 20, 26, |h| h == previous.handle).is_some());
    }

    #[test]
    fn reject_conflicts_cycles_and_invalid_indices() {
        let actor: Handle = (5 << 54) | (19 << 32) | 3;
        let mut buffer: Commands = unsafe { std::mem::zeroed() };
        assert!(!buffer.available(actor, 247));
        buffer.allocator = 1;
        assert!(buffer.available(actor, 247));
        let mut first = 0;
        let mut end = -1;
        let bucket = &raw const first;
        let next = &raw const end;
        let key = &raw const actor;
        let pending = Change {
            target: 0,
            reserved: 0,
            ty: 247,
        };
        let change = &raw const pending;
        let mut rows: Changes = unsafe { std::mem::zeroed() };
        rows.rows = &change;
        rows.count = 1;
        rows.layout = Layout { shift: 0, pages: 1 };
        let value = &raw const rows;
        buffer.hashes = &bucket;
        buffer.next = &next;
        buffer.keys = &key;
        buffer.changes = &value;
        buffer.entries = rows.layout;
        buffer.buckets = rows.layout;
        buffer.values = rows.layout;
        buffer.entry_count = 1;
        buffer.value_count = 1;
        buffer.bucket_count = 1;
        assert!(!buffer.available(actor, 247));
        assert!(buffer.available(actor, 248));
        assert!(buffer.available(actor + 1, 247));
        rows.flags = 2;
        assert!(!buffer.available(actor, 248));
        rows.flags = 0;
        end = 0;
        assert!(!buffer.available(actor + 1, 247));
        first = 1;
        assert!(!buffer.available(actor, 247));
        std::hint::black_box((rows, first, end));
    }
}
