//! Read existing client ECS directories. BG3 guarantees their lifetime until
//! the end of the current system invocation. Only mark_changed writes through
//! these views; component insertion/removal uses the engine's command buffer.

pub(super) mod watch;
use super::{Array, Handle, INVALID_ID, Id, Table, abi, memory::plausible};
use std::{
    mem::offset_of,
    sync::atomic::{AtomicU64, AtomicUsize, Ordering},
};

pub(super) const PERSISTENT: u32 = 0x880;
pub(super) const FRAME: u32 = 0x280;
fn index(id: Id) -> u32 {
    u32::from(id & 0x7fff) + if id & 0x8000 != 0 { PERSISTENT } else { 0 }
}

#[repr(C)]
struct Bits {
    first: AtomicU64,
    count: u32,
    capacity: u32,
}
impl Bits {
    fn word(&self, bit: u32) -> Option<&AtomicU64> {
        if bit >= self.count || self.count > self.capacity {
            return None;
        }
        if self.capacity <= 64 {
            return Some(&self.first);
        }
        let data = self.first.load(Ordering::Relaxed) as usize;
        if !plausible(data, 8 * (1 + (bit / 64) as usize)) {
            return None;
        }
        let ptr = (data as *const AtomicU64).wrapping_add((bit / 64) as usize);
        if !ptr.is_aligned() {
            return None;
        }
        Some(unsafe { &*ptr.cast::<AtomicU64>() })
    }
}

/// This is an ECS map, with different allocation limits and hash functions
/// from the small equipment slot maps in game.rs.
pub trait Key: Copy + Eq {
    fn hash(self) -> u64;
}
impl Key for Handle {
    fn hash(self) -> u64 {
        self
    }
}
impl Key for Id {
    fn hash(self) -> u64 {
        u64::from(index(self)) * 0x10001
    }
}
impl<K: Key, V> Table<K, V> {
    fn rows_valid(&self) -> bool {
        let keys = &self.keys;
        keys.count != 0
            && keys.count <= keys.capacity
            && keys.count <= 1 << 24
            && !keys.data.is_null()
            && !self.values.data.is_null()
            && keys.count <= self.values.capacity
    }
    fn lookup(&self, key: K) -> Option<&V> {
        self.position(key).map(|(_, value)| value)
    }
    fn position(&self, key: K) -> Option<(u32, &V)> {
        let buckets = self.heads.capacity;
        if !self.rows_valid()
            || self.heads.data.is_null()
            || buckets == 0
            || buckets > 1 << 26
            || self.links.data.is_null()
            || self.links.count != self.keys.count
        {
            return None;
        }
        unsafe {
            let mut at = *self
                .heads
                .data
                .add((key.hash() % u64::from(buckets)) as usize);
            for _ in 0..self.keys.count {
                if at < 0 || at as u32 >= self.keys.count {
                    return None;
                }
                let i = at as usize;
                if *self.keys.data.add(i) == key {
                    return Some((i as u32, &*self.values.data.add(i)));
                }
                at = *self.links.data.add(i);
            }
        }
        None
    }
    fn entries(&self) -> impl Iterator<Item = (K, &V)> {
        let n = if self.rows_valid() {
            self.keys.count
        } else {
            0
        };
        (0..n as usize).map(|i| unsafe { (*self.keys.data.add(i), &*self.values.data.add(i)) })
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Type {
    id: Id,
    flags: [u8; 14],
    stride: u16,
    total: u16,
    metadata: [u8; 44],
}
impl Type {
    fn indirect(self) -> bool {
        self.stride == 8 && self.total > self.stride
    }
    fn size(self) -> usize {
        if self.indirect() {
            (self.total - self.stride) as usize
        } else {
            self.stride as usize
        }
    }
}
#[repr(C)]
pub(super) struct System {
    pub instance: usize,
    id: i32,
    order: i32,
    state: [u8; 8],
    pub update: AtomicUsize,
    jobs: [u8; 0xd8],
}
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Location {
    page: u16,
    row: u16,
}
#[repr(C)]
struct Column {
    data: usize,
    dirty: AtomicU64,
}
#[repr(C)]
struct Page {
    columns: [Column; 256],
}
#[repr(C)]
struct Storage {
    members: [u64; 34],
    group: [u8; 8],
    strides: *const u16,
    destructors: usize,
    id: u16,
    flags: [u8; 14],
    pages: Array<*const Page>,
    pages_meta: [u8; 56],
    slots: Table<Id, u8>,
    locations: Table<Handle, Location>,
    pending: [u8; 160],
    events: Table<Id, Table<Handle, usize>>,
    event_flags: [u8; 16],
    modified: [AtomicU64; 4],
}
impl Storage {
    fn member(&self, id: Id) -> bool {
        u32::from(id) < PERSISTENT && self.members[id as usize / 64] & (1 << (id & 63)) != 0
    }
    fn slot(&self, ty: Type) -> Option<u8> {
        if !self.member(ty.id) || self.strides.is_null() || !directory(&self.pages, 65536) {
            return None;
        }
        let field = *self.slots.lookup(ty.id)?;
        if u32::from(field) >= self.slots.keys.count
            || unsafe { *self.strides.add(field as usize) } != ty.stride
        {
            return None;
        }
        Some(field)
    }
    fn column(&self, field: u8, loc: Location) -> Option<&Column> {
        if u32::from(loc.page) >= self.pages.count || loc.row >= 64 {
            return None;
        }
        let page = unsafe { (*self.pages.data.add(loc.page as usize)).as_ref() }?;
        let col = &page.columns[field as usize];
        (col.data != 0).then_some(col)
    }
    fn object(&self, ty: Type, field: u8, loc: Location) -> Option<usize> {
        let col = self.column(field, loc)?;
        let p = col
            .data
            .checked_add(ty.stride as usize * loc.row as usize)?;
        let value = if ty.indirect() {
            unsafe { (p as *const usize).read_unaligned() }
        } else {
            p
        };
        (value != 0).then_some(value)
    }
}

#[repr(C)]
struct Salt {
    generation: u32,
    storage: u16,
    reserved: u16,
}
#[repr(C)]
struct Thread {
    pages: *const *const Salt,
    shift: u16,
    page_count: u16,
    count: u32,
}
#[repr(C)]
struct Pool {
    storages: Array<*const Storage>,
    by_hash: [u8; 64],
    threads: [Thread; 64],
    bookkeeping: [u8; 72],
    dirty: Bits,
}
fn directory<T>(a: &Array<T>, limit: u32) -> bool {
    a.count != 0
        && a.count <= a.capacity
        && a.count <= limit
        && !a.data.is_null()
        && a.data.is_aligned()
}
impl Pool {
    fn storage(&self, i: usize) -> Option<&Storage> {
        if i >= self.storages.count as usize {
            return None;
        }
        unsafe { (*self.storages.data.add(i)).as_ref() }.filter(|s| s.id as usize == i)
    }
    fn salt(&self, h: Handle) -> Option<&Salt> {
        let thread = self.threads.get((h >> 54) as usize)?;
        let row = h as u32;
        if thread.pages.is_null() || row >= thread.count || thread.shift > 30 {
            return None;
        }
        let page = row >> thread.shift;
        if page >= u32::from(thread.page_count) {
            return None;
        }
        let salts = unsafe { *thread.pages.add(page as usize) };
        if salts.is_null() {
            return None;
        }
        Some(unsafe { &*salts.add((row & ((1u32 << thread.shift) - 1)) as usize) })
    }
    fn current(&self, h: Handle) -> Option<&Salt> {
        self.salt(h).filter(|s| s.matches(h))
    }
    fn resolve(&self, h: Handle) -> Option<&Storage> {
        self.storage(self.current(h)?.storage as usize)
    }
}
impl Salt {
    fn matches(&self, h: Handle) -> bool {
        self.generation == ((h >> 32) & 0x3fffff) as u32
    }
}

#[repr(C)]
pub(super) struct ClientWorld {
    replication: usize,
    registered: Bits,
    types: *const Type,
    pub type_count: u32,
    system_vtable: usize,
    pub systems: Array<System>,
    scheduling: [u8; 0x151],
    pub active: u8,
    queries: [u8; 0x7e],
    storage: *const Pool,
}
impl ClientWorld {
    pub(super) fn system(&self, id: Id) -> Option<&System> {
        if !directory(&self.systems, 4096) || u32::from(id) >= self.systems.count {
            return None;
        }
        let entry = unsafe { &*self.systems.data.add(id as usize) };
        (entry.id == i32::from(id)).then_some(entry)
    }
    pub fn ready(&self) -> bool {
        self.active != 0 && directory(&self.systems, 4096) && !self.storage.is_null()
    }
    fn describe(&self, id: Id) -> Option<Type> {
        let i = index(id);
        if id == INVALID_ID
            || i >= PERSISTENT + FRAME
            || i >= self.type_count
            || self.types.is_null()
            || self.registered.word(i)?.load(Ordering::Relaxed) & (1 << (i & 63)) == 0
        {
            return None;
        }
        let ty = unsafe { *self.types.add(i as usize) };
        (ty.id == id && ty.total >= ty.stride).then_some(ty)
    }
    fn pool(&self) -> Option<&Pool> {
        unsafe { self.storage.as_ref() }.filter(|p| directory(&p.storages, 65536))
    }
}

const _: () = {
    assert!(size_of::<usize>() == 8);
    assert!(size_of::<Type>() == 0x40 && size_of::<System>() == 0xf8);
    assert!(offset_of!(System, id) == 8 && offset_of!(System, update) == 0x18);
    assert!(offset_of!(Storage, strides) == 0x118);
    assert!(offset_of!(Storage, id) == 0x128 && offset_of!(Storage, pages) == 0x138);
    assert!(offset_of!(Storage, slots) == 0x180 && offset_of!(Storage, locations) == 0x1c0);
    assert!(offset_of!(Storage, events) == 0x2a0 && offset_of!(Storage, modified) == 0x2f0);
    assert!(offset_of!(Pool, threads) == 0x50 && offset_of!(Pool, dirty) == 0x498);
    assert!(offset_of!(ClientWorld, types) == 0x18 && offset_of!(ClientWorld, systems) == 0x30);
    assert!(offset_of!(ClientWorld, active) == 0x191 && offset_of!(ClientWorld, storage) == 0x210);
};

/// The native observer keeps these values local. The application can only
/// borrow a view within the callback and cannot send it to another thread.
#[derive(Default)]
pub(super) struct ClientObservation {
    pub(super) ptr: usize,
    pub(super) client: usize,
}
impl ClientObservation {
    pub(super) fn view(&self) -> World<'_> {
        World {
            ptr: self.ptr,
            client: self.client,
            phase: std::marker::PhantomData,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Default))]
pub struct World<'phase> {
    pub(super) ptr: usize,
    pub(super) client: usize,
    phase: std::marker::PhantomData<&'phase std::cell::Cell<()>>,
}
const _: () = assert!(size_of::<World>() == 2 * size_of::<usize>());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ComponentState {
    Expired,
    Absent,
    Present(usize),
}

/// A newly issued handle can precede publication of its directory entry.
/// Only the exact generation still occupying the slot at issue is ambiguous.
/// Once it changes, normal expiry checks apply even before a component arrives.
#[derive(Clone, Copy, Default)]
pub(super) struct Issuance(Option<u32>);

impl Issuance {
    pub(super) fn capture(w: World, h: Handle) -> Self {
        let previous = w
            .native()
            .filter(|native| native.ready())
            .and_then(ClientWorld::pool)
            .and_then(|pool| pool.salt(h))
            .filter(|salt| !salt.matches(h))
            .map(|salt| salt.generation);
        Self(previous)
    }

    pub(super) fn read(&mut self, w: World, h: Handle, id: Id) -> Option<ComponentState> {
        w.component_after_issue(h, id, self)
    }
}

impl World<'_> {
    pub(super) fn native(&self) -> Option<&ClientWorld> {
        if !plausible(self.ptr, size_of::<ClientWorld>()) || !self.ptr.is_multiple_of(8) {
            return None;
        }
        unsafe { (self.ptr as *const ClientWorld).as_ref() }
    }
    pub(super) fn ty(self, name: &str) -> Id {
        abi::api().map_or(INVALID_ID, |api| api.lookup(name, false))
    }
    pub(super) fn system_id(self, name: &str) -> Id {
        abi::api().map_or(INVALID_ID, |api| api.lookup(name, true))
    }
    pub(super) fn state(self) -> u32 {
        unsafe {
            let machine = super::field::<usize>(self.client, 0x90);
            let current = super::field::<usize>(machine, 0);
            super::field::<u32>(current, 16)
        }
    }
    pub(super) fn system(self, id: Id) -> usize {
        self.native()
            .and_then(|n| n.system(id))
            .map_or(0, |s| s.instance)
    }
    pub(super) fn size(self, id: Id) -> usize {
        self.native()
            .and_then(|n| n.describe(id))
            .map_or(0, Type::size)
    }
    #[cfg(test)]
    pub(super) fn storage(self, index: u16) -> usize {
        self.native()
            .and_then(ClientWorld::pool)
            .and_then(|p| p.storage(index as usize))
            .map_or(0, |s| s as *const Storage as usize)
    }
    fn lookup(&self, h: Handle, id: Id) -> Option<usize> {
        let native = self.native()?;
        let ty = native.describe(id)?;
        let storage = native.pool()?.resolve(h)?;
        if id & 0x8000 != 0 {
            return storage.events.lookup(id)?.lookup(h).copied();
        }
        let field = storage.slot(ty)?;
        storage.object(ty, field, *storage.locations.lookup(h)?)
    }
    /// Persistent components of a previously issued handle in this world.
    /// None means that the current phase cannot prove presence or absence.
    pub(super) fn component_state(self, h: Handle, id: Id) -> Option<ComponentState> {
        self.component_after_issue(h, id, &mut Issuance::default())
    }
    fn component_after_issue(
        self,
        h: Handle,
        id: Id,
        issue: &mut Issuance,
    ) -> Option<ComponentState> {
        let native = self.native()?;
        if !super::valid(h) || u32::from(id) >= PERSISTENT || !native.ready() {
            return None;
        }
        let ty = native.describe(id)?;
        let pool = native.pool()?;
        let salt = pool.salt(h)?;
        if issue.0 == Some(salt.generation) {
            return None;
        }
        issue.0 = None;
        if !salt.matches(h) {
            return Some(ComponentState::Expired);
        }
        let storage = pool.storage(salt.storage as usize)?;
        let loc = *storage.locations.lookup(h)?;
        if !storage.member(id) {
            if !directory(&storage.pages, 65536)
                || loc.row >= 64
                || u32::from(loc.page) >= storage.pages.count
                || unsafe { (*storage.pages.data.add(loc.page as usize)).is_null() }
            {
                return None;
            }
            return Some(ComponentState::Absent);
        }
        storage
            .object(ty, storage.slot(ty)?, loc)
            .map(ComponentState::Present)
    }
    pub(super) fn get(self, h: Handle, id: Id) -> usize {
        self.lookup(h, id).unwrap_or(0)
    }
    pub(super) fn component<T>(self, h: Handle, id: Id) -> *mut T {
        self.get(h, id) as *mut T
    }

    /// Both the storage address and its index can survive a membership
    /// change. Check the current member bit before reading each column.
    pub(super) fn each(self, id: Id, mut visit: impl FnMut(Handle, usize)) -> usize {
        let Some(native) = self.native() else {
            return 0;
        };
        let Some(ty) = native.describe(id) else {
            return 0;
        };
        let Some(pool) = native.pool() else { return 0 };
        let n = pool.storages.count as usize;
        let mut count = 0;
        for i in 0..n {
            let Some(s) = pool.storage(i) else {
                continue;
            };
            if id & 0x8000 != 0 {
                if let Some(events) = s.events.lookup(id) {
                    for (h, &value) in events.entries() {
                        if value != 0 {
                            visit(h, value);
                            count += 1;
                        }
                    }
                }
                continue;
            }
            let Some(field) = s.slot(ty) else { continue };
            for (h, &loc) in s.locations.entries() {
                if let Some(p) = s.object(ty, field, loc) {
                    visit(h, p);
                    count += 1;
                }
            }
        }
        count
    }
    pub(super) fn mark_changed(self, h: Handle, id: Id) -> bool {
        if id & 0x8000 != 0 {
            return false;
        }
        let Some(native) = self.native() else {
            return false;
        };
        let Some(ty) = native.describe(id) else {
            return false;
        };
        let Some(pool) = native.pool() else {
            return false;
        };
        let Some(storage) = pool.resolve(h) else {
            return false;
        };
        let Some(field) = storage.slot(ty) else {
            return false;
        };
        let Some(&loc) = storage.locations.lookup(h) else {
            return false;
        };
        let Some(column) = storage.column(field, loc) else {
            return false;
        };
        let Some(word) = pool.dirty.word(storage.id as u32) else {
            return false;
        };
        column.dirty.fetch_or(1 << loc.row, Ordering::Relaxed);
        storage.modified[field as usize / 64].fetch_or(1 << (field & 63), Ordering::Relaxed);
        word.fetch_or(1 << (storage.id & 63), Ordering::Relaxed);
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Fixed, NULL_HANDLE};
    use std::ptr::null;

    fn one<K, V>(key: &mut K, value: &mut V) -> Table<K, V> {
        static BUCKET: i32 = 0;
        static END: i32 = -1;
        Table {
            heads: Fixed {
                data: (&raw const BUCKET).cast_mut(),
                capacity: 1,
                padding: 0,
            },
            links: Array {
                data: (&raw const END).cast_mut(),
                capacity: 1,
                count: 1,
            },
            keys: Array {
                data: key,
                capacity: 1,
                count: 1,
            },
            values: Fixed {
                data: value,
                capacity: 1,
                padding: 0,
            },
        }
    }

    #[test]
    #[ignore = "release cost of an ECS directory with no matches"]
    fn empty_directory_timings() {
        use std::{hint::black_box, time::Instant};
        const DIRECTORIES: usize = 4096;
        const SWEEPS: usize = 2000;
        // Each storage has a distinct identity and a live stride array.
        // The measured path excludes row visits and component callbacks.
        let mut ty: Type = unsafe { std::mem::zeroed() };
        ty.stride = 4;
        ty.total = 4;
        let stores: Vec<_> = (0..DIRECTORIES)
            .map(|i| {
                let mut s: Storage = unsafe { std::mem::zeroed() };
                s.id = i as u16;
                s.strides = &raw const ty.stride;
                s
            })
            .collect();
        let mut pointers: Vec<*const Storage> = stores.iter().map(std::ptr::from_ref).collect();
        let mut pool: Pool = unsafe { std::mem::zeroed() };
        pool.storages = Array {
            data: pointers.as_mut_ptr(),
            count: DIRECTORIES as u32,
            capacity: DIRECTORIES as u32,
        };
        let mut client: ClientWorld = unsafe { std::mem::zeroed() };
        client.storage = &raw const pool;
        client.types = &raw const ty;
        client.type_count = 1;
        client.registered.first = AtomicU64::new(1);
        client.registered.count = 1;
        client.registered.capacity = 64;
        let sample = ClientObservation {
            ptr: (&raw const client) as usize,
            client: 0,
        };
        let sweep = || black_box(sample.view()).each(0, |_, _| unreachable!());
        for _ in 0..16 {
            assert_eq!(sweep(), 0);
        }
        for _ in 0..5 {
            let start = Instant::now();
            for _ in 0..SWEEPS {
                assert_eq!(sweep(), 0);
            }
            eprintln!(
                "directories={DIRECTORIES} sweeps={SWEEPS} ns_per_sweep={}",
                start.elapsed().as_nanos() / SWEEPS as u128
            );
        }
        black_box((&stores, &pointers, &pool, &ty, &client));
    }

    #[test]
    fn directory_and_generation_checks() {
        // Synthetic one-row client with persistent and event components.
        // Native structs contain only integers, atomic integers and raw pointers.
        let mut normal = 34u16;
        let mut event = 0x8004;
        let mut types = vec![unsafe { std::mem::zeroed::<Type>() }; (PERSISTENT + FRAME) as usize];
        for id in [normal, event] {
            let t = &mut types[index(id) as usize];
            t.id = id;
            t.stride = 4;
            t.total = 4;
        }
        let mut bitmap = [0u64; 44];
        bitmap[0] = 1 << normal;
        bitmap[index(event) as usize / 64] = 1 << (index(event) & 63);
        let mut page: Page = unsafe { std::mem::zeroed() };
        let mut values = [0i32; 64];
        values[63] = 7;
        page.columns[0].data = values.as_mut_ptr() as usize;
        let mut page_ptr = &raw const page;
        let mut storage: Storage = unsafe { std::mem::zeroed() };
        storage.pages = Array {
            data: &mut page_ptr,
            capacity: 1,
            count: 1,
        };
        storage.members[0] = bitmap[0];
        storage.strides = &raw const types[normal as usize].stride;
        let mut entity: Handle = (5 << 54) | (19 << 32) | 3;
        let mut location = Location { page: 0, row: 63 };
        let mut slot = 0;
        storage.slots = one(&mut normal, &mut slot);
        storage.locations = one(&mut entity, &mut location);
        let mut event_object = (&raw mut values[2]) as usize;
        let mut events = one(&mut entity, &mut event_object);
        storage.events = one(&mut event, &mut events);
        let mut sp = &raw const storage;
        let mut pool: Pool = unsafe { std::mem::zeroed() };
        pool.storages = Array {
            data: &raw mut sp,
            capacity: 1,
            count: 1,
        };
        let mut salts: [Salt; 4] = unsafe { std::mem::zeroed() };
        salts[3].generation = 19;
        let page_salts = salts.as_ptr();
        pool.threads[5] = Thread {
            pages: &page_salts,
            shift: 2,
            page_count: 1,
            count: 4,
        };
        pool.dirty.count = 1;
        pool.dirty.capacity = 64;
        let mut client: ClientWorld = unsafe { std::mem::zeroed() };
        client.storage = &raw const pool;
        client.types = types.as_ptr();
        client.type_count = types.len() as u32;
        client.registered.first = AtomicU64::new(bitmap.as_ptr() as u64);
        client.registered.count = 44 * 64;
        client.registered.capacity = 44 * 64;
        let sample = ClientObservation {
            ptr: (&raw const client) as usize,
            client: 0,
        };
        let w = sample.view();
        let expected = (&raw mut values[63]) as usize;
        assert_eq!(w.component_state(entity, normal), None);
        let mut system: System = unsafe { std::mem::zeroed() };
        client.systems = Array {
            data: &raw mut system,
            capacity: 1,
            count: 1,
        };
        client.active = 1;
        std::hint::black_box(&client);
        assert_eq!(
            w.component_state(entity, normal),
            Some(ComponentState::Present(expected))
        );
        assert_eq!(
            w.component_state(entity + (1 << 32), normal),
            Some(ComponentState::Expired)
        );
        // A command returns a recycled handle before the directory publishes it.
        // Old components in the same slot must not be read or mistaken for loss.
        let next = entity + (1 << 32);
        let mut issue = Issuance::capture(w, next);
        let mut withdrawn = issue;
        let mut missing_component = issue;
        let mut missing_location = issue;
        let mut original = Issuance::capture(w, entity);
        assert_eq!(issue.read(w, next, normal), None);
        assert_eq!(issue.read(w, next, normal), None);
        assert_eq!(
            w.component_state(next, normal),
            Some(ComponentState::Expired)
        );
        salts[3].generation = 20;
        std::hint::black_box(&salts);
        assert_eq!(
            original.read(w, entity, normal),
            Some(ComponentState::Expired)
        );
        assert_eq!(missing_location.read(w, next, normal), None);
        let previous = entity;
        entity = next;
        std::hint::black_box(&entity);
        storage.members[0] = 0;
        std::hint::black_box(&storage);
        assert_eq!(
            missing_component.read(w, next, normal),
            Some(ComponentState::Absent)
        );
        storage.members[0] = bitmap[0];
        std::hint::black_box(&storage);
        assert_eq!(
            issue.read(w, next, normal),
            Some(ComponentState::Present(expected))
        );
        salts[3].generation = 21;
        std::hint::black_box(&salts);
        assert_eq!(issue.read(w, next, normal), Some(ComponentState::Expired));
        assert_eq!(
            withdrawn.read(w, next, normal),
            Some(ComponentState::Expired)
        );
        salts[3].generation = 19;
        entity = previous;
        std::hint::black_box((&salts, &entity));
        // Even a temporarily incomplete directory confirmed the new salt.
        // Seeing the original salt again cannot reopen the issuance window.
        for mut checked in [issue, missing_component, missing_location, withdrawn] {
            assert_eq!(checked.read(w, next, normal), Some(ComponentState::Expired));
        }
        assert_eq!(w.component_state(entity, event), None);
        assert_eq!(w.component_state(NULL_HANDLE, normal), None);
        storage.members[0] = 0;
        std::hint::black_box(&storage);
        assert_eq!(
            w.component_state(entity, normal),
            Some(ComponentState::Absent)
        );
        storage.members[0] = bitmap[0];
        assert_eq!(w.size(normal), 4);
        assert_eq!(w.get(entity, normal), expected);
        assert_eq!(w.create(entity, normal), 0);
        assert!(!w.remove(entity, normal));
        assert_eq!(w.get(entity + (1 << 32), normal), 0);
        assert_eq!(w.get(NULL_HANDLE, normal), 0);
        assert_eq!(w.get(entity, INVALID_ID), 0);
        assert_eq!(w.get(entity, event), event_object);
        assert!(!w.mark_changed(entity, event));
        assert!(w.mark_changed(entity, normal));
        assert_eq!(page.columns[0].dirty.load(Ordering::Relaxed), 1 << 63);
        assert_eq!(storage.modified[0].load(Ordering::Relaxed), 1);
        assert_eq!(pool.dirty.first.load(Ordering::Relaxed), 1);
        let mut watch = watch::Events::default();
        watch.add(w, entity, &[normal, event]);
        assert!(watch.changed(w));
        page.columns[0].dirty.store(0, Ordering::Relaxed);
        assert!(!watch.changed(w));
        storage.modified[0].store(0, Ordering::Relaxed);
        // Moving a watched row or recycling its handle does not require a
        // change in the storage's total count or an outstanding dirty bit.
        location.row = 62;
        std::hint::black_box(location.row);
        assert!(watch.changed(w));
        location.row = 63;
        std::hint::black_box(location.row);
        assert!(!watch.changed(w));
        salts[3].generation += 1;
        std::hint::black_box(&salts);
        assert!(watch.changed(w));
        let mut pending = watch::Events::default();
        pending.add(w, entity, &[normal]);
        assert!(!pending.changed(w));
        salts[3].generation -= 1;
        std::hint::black_box(&salts);
        assert!(pending.changed(w));
        assert!(!watch.changed(w));

        let mut keys = [entity + 1, entity];
        let mut entries = [Location { page: 0, row: 6 }, location];
        let mut links = [1, -1];
        storage.locations.keys = Array {
            data: keys.as_mut_ptr(),
            capacity: 2,
            count: 2,
        };
        storage.locations.values = Fixed {
            data: entries.as_mut_ptr(),
            capacity: 2,
            padding: 0,
        };
        storage.locations.links = Array {
            data: links.as_mut_ptr(),
            capacity: 2,
            count: 2,
        };
        std::hint::black_box(&storage);
        assert!(!watch.changed(w), "unrelated key insertion");
        keys.swap(0, 1);
        entries.swap(0, 1);
        std::hint::black_box((&keys, &entries));
        assert!(!watch.changed(w), "dense map reordered without an ECS move");
        keys[0] += 2;
        std::hint::black_box(&keys);
        assert!(watch.changed(w), "same count, watched key replaced");
        storage.locations = one(&mut entity, &mut location);
        std::hint::black_box(&storage);
        assert_eq!(w.storage(0), sp as usize);
        let check = |h, p| {
            assert_eq!(h, entity);
            assert_eq!(p, expected)
        };
        assert_eq!(w.each(normal, check), 1);
        // Recycle one storage at the same address and count. Membership
        // can change before the next visibility or inventory callback.
        storage.members[0] = 0;
        std::hint::black_box(&storage);
        assert_eq!(w.each(normal, check), 0);
        storage.members[0] = bitmap[0];
        std::hint::black_box(&storage);
        assert_eq!(w.each(normal, check), 1);
        sp = null();
        std::hint::black_box(sp);
        assert_eq!(w.component_state(entity, normal), None);
        assert_eq!(w.each(normal, check), 0);
        sp = &raw const storage;
        storage.strides = null();
        std::hint::black_box(storage.strides);
        assert_eq!(w.component_state(entity, normal), None);
        assert_eq!(w.each(normal, check), 0);
        storage.strides = &raw const types[normal as usize].stride;
        assert_eq!(w.each(normal, check), 1);
        std::hint::black_box(storage.strides);
        slot = 17;
        std::hint::black_box(slot);
        assert_eq!(w.each(normal, check), 0);
        slot = 0;
        assert_eq!(w.each(normal, check), 1);
        assert_eq!(w.each(event, |_, p| assert_eq!(p, event_object)), 1);
        location.row = 64;
        assert_eq!(w.component_state(entity, normal), None);
        assert_eq!(w.each(normal, check), 0);
        assert_eq!(w.get(entity, normal), 0);
        assert!(!w.mark_changed(entity, normal));
        location.row = 0;
        let pointers = [values.as_ptr() as usize; 64];
        page.columns[0].data = pointers.as_ptr() as usize;
        types[normal as usize].stride = 8;
        types[normal as usize].total = 264;
        assert_eq!(w.size(normal), 256);
        assert_eq!(w.get(entity, normal), pointers[0]);
        assert_eq!(w.each(normal, |_, p| assert_eq!(p, pointers[0])), 1);
        // A native table can be detached or replaced while an external
        // visibility resolver owns a copied observation. The provider must
        // distinguish a verified empty slot from a lost table on readback.
        use crate::engine::{Types, Visible};
        let mut rows = [Visible::default(); 64];
        page.columns[0].data = rows.as_mut_ptr() as usize;
        types[normal as usize].stride = size_of::<Visible>() as u16;
        types[normal as usize].total = size_of::<Visible>() as u16;
        let bindings = Types {
            rows: normal,
            ..Default::default()
        };
        let mut visited = false;
        bindings.visit_missed(w, entity, |observed| {
            visited = true;
            assert_eq!(observed.get(0), None);
            assert!(observed.current());
            salts[3].generation += 1;
            std::hint::black_box(&salts);
            assert!(!observed.current());
            salts[3].generation -= 1;
            std::hint::black_box(&salts);
            assert!(observed.current());
            storage.members[0] = 0;
            std::hint::black_box(&storage);
            assert!(!observed.current());
            storage.members[0] = bitmap[0];
            std::hint::black_box(&storage);
            assert!(observed.current());
            page.columns[0].data = 0;
            std::hint::black_box(&page);
            assert!(!observed.current());
            assert_eq!(observed.get(0), None);
        });
        assert!(visited);
        bitmap[0] = 0;
        assert_eq!(w.size(normal), 0);
        assert_eq!(w.get(entity, normal), 0);
        std::hint::black_box((sp, slot, location, bitmap, page));
    }
}
