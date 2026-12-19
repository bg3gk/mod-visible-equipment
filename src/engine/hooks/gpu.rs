//! The renderer owns the graphics submission slot and two recorder arrays.
//! A replacement invalidates the observation, even at the same row index.
use super::{Point, exchange, host, replace};
use crate::engine::{at, build, read, writable};
use std::sync::atomic::AtomicUsize;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::engine) struct Device {
    pub renderer: usize,
    pub state: usize,
    pub logical: u64,
}
#[derive(Clone, Copy)]
pub(in crate::engine) struct Recorder {
    pub bank: usize,
    pub storage: usize,
    pub index: usize,
}
pub(super) struct Entry {
    owner: Device,
    recorder: Option<Recorder>,
    offset: usize,
    original: usize,
}
const SUBMISSION: u64 = u64::from_be_bytes(*b"vk.queue");
const BANKS: [u64; 2] = [
    u64::from_be_bytes(*b"vk.rec.0"),
    u64::from_be_bytes(*b"vk.rec.1"),
];
const BANK_OFFSET: [usize; 2] = [0, 0x2100];
const STRIDE: usize = 0x198;
fn address(base: usize, offset: usize) -> Result<usize, ()> {
    if base == 0 {
        return Err(());
    }
    let p = base.checked_add(offset).ok_or(())?;
    if !read(p, size_of::<usize>()) || !p.is_multiple_of(8) {
        return Err(());
    }
    Ok(p)
}
fn word(base: usize, offset: usize) -> Result<usize, ()> {
    let p = address(base, offset)?;
    Ok(unsafe { *(p as *const usize) })
}

impl Device {
    pub fn queue(self, original: usize, callback: usize) -> Point {
        Point {
            alias: "renderer.vulkan.queue.submit2",
            location: super::Location::Device(
                Entry {
                    owner: self,
                    recorder: None,
                    offset: 0x420,
                    original,
                },
                callback,
            ),
        }
    }
    pub fn recorder(
        self,
        row: Recorder,
        alias: &'static str,
        offset: usize,
        original: usize,
        callback: usize,
    ) -> Point {
        Point {
            alias,
            location: super::Location::Device(
                Entry {
                    owner: self,
                    recorder: Some(row),
                    offset,
                    original,
                },
                callback,
            ),
        }
    }
}
impl Recorder {
    fn matches(self, storage: usize, count: u32, capacity: u32) -> bool {
        self.storage != 0
            && self.storage == storage
            && self.index < count as usize
            && count <= capacity
            && count <= 8
    }
}
/// Validate the common device and each recorder array once per application
/// observation. Transfers always start with a fresh lookup for every slot.
#[derive(Default)]
pub(super) struct Snapshot {
    owner: Option<Device>,
    banks: [Option<(usize, u32, u32)>; 2],
}
impl Entry {
    fn location(&self) -> (u64, u32) {
        match self.recorder {
            None => (SUBMISSION, self.offset as u32),
            Some(row) => (BANKS[row.bank], (STRIDE * row.index + self.offset) as u32),
        }
    }
    pub(super) fn declaration(
        &self,
        key: u64,
        alias: &'static str,
        world: u64,
        generation: u64,
    ) -> host::Binding<'static> {
        let (storage, offset) = self.location();
        host::Binding::component(
            key,
            alias,
            storage,
            host::Instance {
                world,
                generation,
                ..Default::default()
            },
            offset,
            8,
            "vulkan-dispatch-x64",
            super::adapter,
        )
    }
    fn resolve(&self, snapshot: &mut Snapshot) -> Result<Option<usize>, ()> {
        let d = self.owner;
        if snapshot.owner != Some(d) {
            if word(at(build().vk.renderer), 0)? != d.renderer
                || word(d.renderer, 0x4278)? != d.state
                || word(d.state, 0x3d0)? as u64 != d.logical
            {
                return Ok(None);
            }
            *snapshot = Snapshot {
                owner: Some(d),
                ..Default::default()
            };
        }
        let Some(row) = self.recorder else {
            return address(d.state, self.offset).map(Some);
        };
        let bank = snapshot.banks.get_mut(row.bank).ok_or(())?;
        if bank.is_none() {
            let owner = d.renderer.checked_add(BANK_OFFSET[row.bank]).ok_or(())?;
            if word(owner, 8)? != d.state {
                return Ok(None);
            }
            let storage = word(owner, 0x28)?;
            let sizes = word(owner, 0x30)?;
            let (count, capacity) = ((sizes >> 32) as u32, sizes as u32);
            if !row.matches(storage, count, capacity) {
                return Ok(None);
            }
            if !storage.is_multiple_of(8) || !read(storage, count as usize * STRIDE) {
                return Err(());
            }
            *bank = Some((storage, count, capacity));
        }
        let (storage, count, capacity) = bank.ok_or(())?;
        if !row.matches(storage, count, capacity) {
            return Ok(None);
        }
        if self.offset > STRIDE - 8 || !self.offset.is_multiple_of(8) {
            return Err(());
        }
        Ok(Some(storage + self.location().1 as usize))
    }
    pub(super) fn owns(&self, callback: usize, snapshot: &mut Snapshot) -> bool {
        let Ok(Some(ptr)) = self.resolve(snapshot) else {
            return false;
        };
        let slot = unsafe { &*(ptr as *const AtomicUsize) };
        slot.load(std::sync::atomic::Ordering::Acquire) == callback
    }
    pub(super) fn apply(&self, callback: usize, action: u32) -> i32 {
        let ptr = match self.resolve(&mut Snapshot::default()) {
            Err(()) => return host::UNCERTAIN,
            Ok(None) if matches!(action, host::DETACH | host::VERIFY_GONE) => return host::OK,
            Ok(None) => return host::REJECTED,
            Ok(Some(ptr)) => ptr,
        };
        let slot = unsafe { &*(ptr as *const AtomicUsize) };
        exchange(slot, self.original, callback, action, |from, to| {
            if !writable(ptr, 8) {
                return host::REJECTED;
            }
            replace(slot, from, to)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recorder_replacement_does_not_inherit_the_previous_rows() {
        let row = Recorder {
            bank: 0,
            storage: 30,
            index: 1,
        };
        assert!(row.matches(30, 2, 2));
        assert!(!row.matches(31, 2, 2));
        assert!(!row.matches(30, 1, 2));
        assert!(!row.matches(30, 4, 2));
        assert!(!row.matches(30, 9, 9));
    }
}
