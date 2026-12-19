//! Physical slots declared by client, UI and renderer providers. GateKit owns every
//! transition. A group becomes usable only after the complete set is verified.
mod call;
mod gpu;

use super::{
    abi, at,
    client::equipment_types::{Field, Sample},
    read, session,
};
use gatekit_sdk::bindings as host;
pub(in crate::engine) use gpu::{Device, Recorder};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::*},
    },
};
use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};

pub(in crate::engine) struct Point {
    alias: &'static str,
    location: Location,
}
enum Location {
    Call(call::Site, usize),
    Table {
        rva: u32,
        target: u32,
        callback: usize,
    },
    Device(gpu::Entry, usize),
    Sheath(Box<Field>),
}
impl Point {
    pub fn call(alias: &'static str, site: u32, target: u32, callback: usize) -> Self {
        Self {
            alias,
            location: Location::Call(call::Site::new(site, target), callback),
        }
    }
    pub fn table(alias: &'static str, rva: u32, target: u32, callback: usize) -> Self {
        Self {
            alias,
            location: Location::Table {
                rva,
                target,
                callback,
            },
        }
    }
    pub(in crate::engine) fn sheath(alias: &'static str, field: Field) -> Self {
        Self {
            alias,
            location: Location::Sheath(Box::new(field)),
        }
    }
    fn declaration(
        &self,
        image: [u8; 32],
        key: u64,
        world: u64,
        generation: u64,
    ) -> host::Binding<'static> {
        match &self.location {
            Location::Call(site, _) => host::Binding::module(
                key,
                self.alias,
                image,
                site.rva,
                5,
                "x64-direct-call",
                adapter,
            ),
            Location::Table { rva, .. } => host::Binding::module(
                key,
                self.alias,
                image,
                *rva,
                8,
                "x64-function-slot",
                adapter,
            ),
            Location::Device(e, _) => e.declaration(key, self.alias, world, generation),
            Location::Sheath(field) => {
                field.declaration(key, self.alias, world, generation, adapter)
            }
        }
        .exclusive()
    }
    fn owned(&mut self, snapshot: &mut gpu::Snapshot, sample: &mut Sample) -> bool {
        match &mut self.location {
            Location::Device(e, callback) => e.owns(*callback, snapshot),
            Location::Sheath(field) => field.owned(sample),
            _ => self.apply(host::VERIFY) == host::OK,
        }
    }
    fn apply(&mut self, action: u32) -> i32 {
        match &mut self.location {
            Location::Call(_, 0) | Location::Device(_, 0) | Location::Table { callback: 0, .. } => {
                host::REJECTED
            }
            Location::Call(site, callback) => site.apply(*callback, action),
            Location::Table {
                rva,
                target,
                callback,
            } => {
                let original = at(*target);
                if !abi::api().is_some_and(|api| api.code.contains(&original)) {
                    return host::UNCERTAIN;
                }
                table(at(*rva), original, *callback, action)
            }
            Location::Device(e, callback) => e.apply(*callback, action),
            Location::Sheath(field) => {
                let result = field.apply(action);
                if result == host::OK && action == host::VERIFY_GONE && CLOSING.load(Acquire) {
                    field.release_detached();
                }
                result
            }
        }
    }
}

// Header and skin tables are read-only module slots. Change protections
// only for our guarded exchange. Retain any unrelated successor.
pub(super) fn table(address: usize, original: usize, callback: usize, action: u32) -> i32 {
    if address == 0 || !address.is_multiple_of(8) || !read(address, 8) {
        return host::UNCERTAIN;
    }
    let slot = unsafe { &*(address as *const AtomicUsize) };
    exchange(slot, original, callback, action, |from, to| {
        let mut previous = 0;
        unsafe {
            if VirtualProtect(address as _, 8, PAGE_READWRITE, &mut previous) == 0 {
                return host::REJECTED;
            }
            let changed = replace(slot, from, to);
            let mut ignored = 0;
            if VirtualProtect(address as _, 8, previous, &mut ignored) == 0 {
                return host::UNCERTAIN;
            }
            changed
        }
    })
}
fn replace(slot: &AtomicUsize, from: usize, to: usize) -> i32 {
    if slot.compare_exchange(from, to, AcqRel, Acquire).is_ok() {
        host::OK
    } else {
        host::REJECTED
    }
}
fn exchange(
    slot: &AtomicUsize,
    original: usize,
    callback: usize,
    action: u32,
    swap: impl FnOnce(usize, usize) -> i32,
) -> i32 {
    if original == 0 || callback == 0 || original == callback {
        return host::REJECTED;
    }
    let actual = slot.load(Acquire);
    match action {
        host::ATTACH if actual == original => swap(original, callback),
        host::VERIFY if actual == callback => host::OK,
        host::DETACH | host::VERIFY_GONE if actual != callback => host::OK,
        host::DETACH => swap(callback, original),
        _ => host::REJECTED,
    }
}

// Each of the two Vulkan recorder arrays has at most eight rows of three
// callbacks. The key identifies the provider slot, independent of its RVA.
const LIMIT: usize = 48;
const BASE: u64 = 256;
pub(in crate::engine) struct Group {
    id: u64,
    active: AtomicBool,
    state: Mutex<Option<Set>>,
}
struct Set {
    points: Vec<Point>,
    world: u64,
    generation: u64,
    verified: u64,
    committed: bool,
}
impl Set {
    fn ready(&self) -> bool {
        self.committed && self.verified == (1 << self.points.len()) - 1
    }
    fn mark(&mut self, index: usize, action: u32, status: i32) {
        let bit = 1 << index;
        if action == host::VERIFY && status == host::OK {
            self.verified |= bit;
        } else if action != host::DETACH || status != host::REJECTED {
            self.verified &= !bit;
        }
    }
}
impl Group {
    const fn new(id: u64) -> Self {
        Self {
            id,
            active: AtomicBool::new(false),
            state: Mutex::new(None),
        }
    }
    pub fn active(&self) -> bool {
        self.active.load(Acquire) && session::enabled()
    }
    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Set>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn key(&self, index: usize) -> u64 {
        BASE + self.id * LIMIT as u64 + index as u64
    }
    fn change(&self, index: usize, generation: u64, action: u32) -> i32 {
        let mut state = self.slot();
        let Some(set) = state
            .as_mut()
            .filter(|s| s.generation == generation && index < s.points.len())
        else {
            return host::REJECTED;
        };
        if action == host::DETACH {
            self.active.store(false, Release);
        }
        let status = set.points[index].apply(action);
        #[cfg(feature = "fx-trace")]
        if let Location::Sheath(field) = &set.points[index].location
            && (status != host::OK
                || action == host::VERIFY_GONE
                || action == host::VERIFY && field.rechecks() == 0)
        {
            let result = if status != host::OK {
                "unknown"
            } else if action == host::VERIFY {
                "installed"
            } else if field.restored() {
                "restored"
            } else {
                "displaced"
            };
            let mut message = format!(
                "Shield sheath world={} generation={generation} field={} action={action} result={result}",
                set.world, set.points[index].alias
            );
            if field.rechecks() != 0 {
                use std::fmt::Write;
                let _ = write!(message, " rechecks={}", field.rechecks());
            }
            crate::log(message);
        }
        set.mark(index, action, status);
        self.active.store(set.ready(), Release);
        status
    }
    pub fn register(&'static self, points: Vec<Point>) -> bool {
        if points.is_empty() || points.len() > LIMIT {
            return false;
        }
        let dynamic = self.id == QUEUE.id || self.id == CLOTH.id || self.id == SHEATH.id;
        if !points.iter().all(|p| match p.location {
            Location::Device(..) => self.id == QUEUE.id || self.id == CLOTH.id,
            Location::Sheath(_) => self.id == SHEATH.id,
            _ => !dynamic,
        }) {
            return false;
        }
        session::transition(|world, submit| {
            if self.slot().is_some() {
                return false;
            }
            let generation = if dynamic {
                static GENERATION: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                if world == 0 {
                    return false;
                }
                GENERATION.fetch_add(1, Relaxed) + 1
            } else {
                0
            };
            *self.slot() = Some(Set {
                points,
                world,
                generation,
                committed: false,
                verified: 0,
            });
            let accepted = submit(None);
            let mut slot = self.slot();
            if !accepted {
                *slot = None;
                self.active.store(false, Release);
                return false;
            }
            let set = slot.as_mut().unwrap();
            set.committed = true;
            self.active.store(set.ready(), Release);
            set.ready()
        })
    }
    fn removal(&self) -> u64 {
        let bit = 1 << self.id;
        if self.id == QUEUE.id {
            bit | (1 << CLOTH.id)
        } else {
            bit
        }
    }
    pub fn retire(&'static self) -> bool {
        session::transition(|_, submit| {
            if self.slot().is_none() {
                return true;
            }
            submit(Some(self.removal()))
        })
    }
}

pub(in crate::engine) static WARES: Group = Group::new(0);
pub(in crate::engine) static CONSUME: Group = Group::new(1);
pub(in crate::engine) static NOESIS: Group = Group::new(2);
pub(in crate::engine) static DRAW: Group = Group::new(3);
pub(in crate::engine) static QUEUE: Group = Group::new(4);
pub(in crate::engine) static CLOTH: Group = Group::new(5);
pub(in crate::engine) static SHEATH: Group = Group::new(6);
const ALL: [&Group; 7] = [&WARES, &CONSUME, &NOESIS, &DRAW, &QUEUE, &CLOTH, &SHEATH];

static CLOSING: AtomicBool = AtomicBool::new(false);

/// Binding shutdown normally precedes SHUTDOWN. An overlapping transaction
/// can finish later and release its references after VERIFY_GONE instead.
pub(super) fn shutdown() {
    CLOSING.store(true, Release);
    if let Some(set) = SHEATH.slot().as_mut() {
        for point in &mut set.points {
            if let Location::Sheath(field) = &mut point.location {
                field.release_detached();
            }
        }
    }
}

/// A lost row cannot authorize a later callback. Stop delivery before
/// asking the host to retire the remaining members of the same group.
pub(super) fn revoked(world: u64) -> u64 {
    let mut skip = 0;
    let mut snapshot = gpu::Snapshot::default();
    let mut sample = Sample::default();
    for group in ALL {
        let mut slot = group.slot();
        let Some(set) = slot.as_mut().filter(|set| set.committed) else {
            continue;
        };
        let stale = set.generation != 0 && set.world != world;
        if stale
            || !set.ready()
            || set
                .points
                .iter_mut()
                .any(|point| !point.owned(&mut snapshot, &mut sample))
        {
            if group.active.swap(false, Release) {
                crate::log(format!(
                    "Retiring {} after owner change",
                    set.points[0].alias
                ));
            }
            set.verified = 0;
            skip |= group.removal();
        }
    }
    skip
}
pub(super) fn retired(mask: u64) {
    for group in ALL {
        if mask & (1 << group.id) != 0 {
            group.active.store(false, Release);
            *group.slot() = None;
        }
    }
}
pub(super) fn append(image: [u8; 32], skip: Option<u64>, claims: &mut Vec<host::Binding<'static>>) {
    for group in ALL {
        if skip.is_some_and(|mask| mask & (1 << group.id) != 0) {
            continue;
        }
        if let Some(set) = group.slot().as_ref() {
            for (i, point) in set.points.iter().enumerate() {
                claims.push(point.declaration(image, group.key(i), set.world, set.generation));
            }
        }
    }
}
unsafe extern "C" fn adapter(key: u64, generation: u64, action: u32) -> i32 {
    let Some(n) = key.checked_sub(BASE).map(|key| key as usize) else {
        return host::REJECTED;
    };
    let Some(group) = ALL.get(n / LIMIT) else {
        return host::REJECTED;
    };
    catch_unwind(AssertUnwindSafe(|| {
        group.change(n % LIMIT, generation, action)
    }))
    .unwrap_or_else(|_| {
        group.active.store(false, Release);
        host::UNCERTAIN
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    const ORIGINAL: usize = 7;
    const OURS: usize = 9;
    const FOREIGN: usize = 17;
    fn act(slot: &AtomicUsize, action: u32) -> i32 {
        exchange(slot, ORIGINAL, OURS, action, |old, new| {
            replace(slot, old, new)
        })
    }
    fn set() -> Set {
        Set {
            points: vec![
                Point::call("ware.update", 32, 64, OURS),
                Point::call("ware.initial", 40, 64, OURS),
            ],
            world: 0,
            generation: 0,
            committed: false,
            verified: 0,
        }
    }
    #[test]
    fn a_conflicting_second_slot_rolls_back_without_partial_delivery() {
        let mut set = set();
        let a = AtomicUsize::new(ORIGINAL);
        let b = AtomicUsize::new(FOREIGN);
        assert_eq!(act(&a, host::ATTACH), host::OK);
        set.mark(0, host::VERIFY, act(&a, host::VERIFY));
        assert!(!set.ready());
        assert_eq!(act(&b, host::ATTACH), host::REJECTED);
        set.mark(0, host::DETACH, act(&a, host::DETACH));
        assert_eq!(act(&a, host::VERIFY_GONE), host::OK);
        assert!(!set.ready());
        assert_eq!(a.load(Acquire), ORIGINAL);
        assert_eq!(b.load(Acquire), FOREIGN);
    }
    #[test]
    fn commit_requires_both_sites_and_ownership_loss_does_not_overwrite_a_successor() {
        let mut set = set();
        let slots = [AtomicUsize::new(ORIGINAL), AtomicUsize::new(ORIGINAL)];
        for (i, slot) in slots.iter().enumerate() {
            assert_eq!(act(slot, host::ATTACH), host::OK);
            set.mark(i, host::VERIFY, act(slot, host::VERIFY));
            assert!(!set.ready());
        }
        set.committed = true;
        assert!(set.ready());
        slots[1].store(FOREIGN, Release);
        set.mark(1, host::VERIFY, act(&slots[1], host::VERIFY));
        assert!(!set.ready());
        for slot in &slots {
            assert_eq!(act(slot, host::DETACH), host::OK);
            assert_eq!(act(slot, host::VERIFY_GONE), host::OK);
        }
        assert_eq!(slots.map(AtomicUsize::into_inner), [ORIGINAL, FOREIGN]);
    }

    #[test]
    fn physical_claims_cover_only_the_exact_call_or_table_entry() {
        let image = [3; 32];
        let mut keys = std::collections::BTreeSet::new();
        for group in ALL {
            for i in 0..LIMIT {
                assert!(keys.insert(group.key(i)));
            }
        }
        for (point, offset, len) in [
            (Point::call("ui", 64, 32, OURS), 64, 5),
            (Point::table("draw", 96, 32, OURS), 96, 8),
        ] {
            let claim = point.declaration(image, WARES.key(0), 0, 0);
            let d = claim.declaration();
            assert_eq!(
                (d.image, d.module, d.offset, d.length, d.exclusive),
                (image, image, offset, len, 1)
            );
        }
        assert_eq!(QUEUE.removal(), (1 << QUEUE.id) | (1 << CLOTH.id));
        assert_eq!(CLOTH.removal(), 1 << CLOTH.id);
        assert_eq!(WARES.change(0, 5, host::VERIFY), host::REJECTED);
    }
}
