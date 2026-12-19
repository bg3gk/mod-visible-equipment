//! Two narrowly scoped inventory notifications. The callbacks publish values,
//! never borrowed Noesis pointers. Network handles are resolved on the next
//! client ECS update, after dropping the event lock.
use crate::{
    engine::hooks::{CONSUME, Point, WARES},
    engine::*,
    log,
};
use std::{
    collections::HashSet,
    mem::transmute,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use windows_sys::Win32::System::Threading::{
    CRITICAL_SECTION, LeaveCriticalSection, TryEnterCriticalSection,
};

static MARKS: AtomicU64 = AtomicU64::new(0);
static REGISTRY: Mutex<Option<Registry>> = Mutex::new(None);

struct Registry {
    world: usize,
    ty: Id,
    frame: Option<u64>,
    entity: Handle,
}

impl Registry {
    fn new(w: World) -> Self {
        Self {
            world: w.ptr,
            ty: w.ty("gui::registration::VMItemDataSingletonComponent"),
            frame: None,
            entity: 0,
        }
    }

    fn resolve(&mut self, frame: u64, find: impl FnOnce() -> Handle) -> Option<Handle> {
        // A world, inventory and cinematic preview can all need the same
        // registry. Share one ECS query until the singleton is published.
        if !valid(self.entity) && self.frame != Some(frame) {
            self.entity = find();
            self.frame = Some(frame);
        }
        valid(self.entity).then_some(self.entity)
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Use {
    time: f64,
    actor: Handle,
    item: Handle,
}
struct Queue {
    recent: [Use; 512],
    cursor: usize,
    items: Vec<Use>,
}
impl Queue {
    const fn empty() -> Self {
        Self {
            recent: [Use {
                time: 0.,
                item: 0,
                actor: 0,
            }; 512],
            cursor: 0,
            items: Vec::new(),
        }
    }
    fn offer(&mut self, entry: Use) {
        if !entry.time.is_finite()
            || entry.actor == u64::MAX
            || entry.item == u64::MAX
            || self.items.len() == 64
            || self.recent[..self.cursor.min(512)].contains(&entry)
        {
            return;
        }
        self.recent[self.cursor % 512] = entry;
        self.cursor = self.cursor.wrapping_add(1);
        self.items.push(entry);
    }
}
static QUEUE: Mutex<Queue> = Mutex::new(Queue::empty());

unsafe extern "C" fn notify(queue: usize, item: usize, symbol: usize) {
    if WARES.active() {
        MARKS.fetch_add(1, Ordering::Release);
    }
    // SAFETY: site verification pins the original notification signature.
    let original: unsafe extern "C" fn(usize, usize, usize) =
        unsafe { transmute(at(build().wares.target)) };
    unsafe {
        original(queue, item, symbol);
    }
}

unsafe extern "C" fn consume(this: usize, input: usize) -> usize {
    // LogUse begins with a double, then two network entries of 0x28 bytes.
    // Only character -> item entries represent a submitted consumable use.
    unsafe {
        if CONSUME.active()
            && input != 0
            && field::<u32>(input, 8) == 1
            && field::<u32>(input, 0x30) == 2
        {
            let entry = Use {
                time: field(input, 0),
                actor: field(input, 16),
                item: field(input, 0x38),
            };
            QUEUE.lock().unwrap_or_else(|e| e.into_inner()).offer(entry);
        }
        let original: unsafe extern "C" fn(usize, usize) -> usize =
            transmute(at(build().consume.constructor));
        original(this, input)
    }
}

pub(super) fn matches(address: usize, expected: &[u8]) -> bool {
    // All addresses originate from the SHA-256-pinned client image.
    read(address, expected.len())
        && unsafe { std::slice::from_raw_parts(address as *const u8, expected.len()) } == expected
}
pub(super) fn install() {
    let sites = &build().wares;
    let target = notify as *const () as usize;
    if !(matches(
        at(sites.initial) - 27,
        &[0x88, 0x87, 0x98, 4, 0, 0, 0x4c, 0x8d, 0x87, 0x9c, 4, 0, 0],
    ) && matches(
        at(sites.update) - 28,
        &[
            0x41, 0x88, 0x87, 0x98, 4, 0, 0, 0x4d, 0x8d, 0x87, 0x9c, 4, 0, 0,
        ],
    ) && WARES.register(vec![
        Point::call("inventory.wares.update", sites.update, sites.target, target),
        Point::call(
            "inventory.wares.initial",
            sites.initial,
            sites.target,
            target,
        ),
    ])) {
        log("Wares notifications are unavailable");
    }
    let site = &build().consume;
    if !(matches(
        at(site.call) - 8,
        &[0x74, 0x0e, 0x48, 0x8b, 0xd7, 0x48, 0x8b, 0xc8],
    ) && matches(
        at(site.call) + 5,
        &[0x48, 0x8b, 0xd8, 0x48, 0x89, 0x5c, 0x24, 0x30],
    ) && CONSUME.register(vec![Point::call(
        "inventory.consume",
        site.call,
        site.constructor,
        consume as *const () as usize,
    )])) {
        log("Combat log consumption history unavailable");
    }
}

pub(crate) fn wares_epoch() -> u64 {
    MARKS.load(Ordering::Acquire)
}

/// None means that the UI registry is temporarily unavailable. Missing items
/// have no current view model and keep their previous observed value.
pub(crate) fn wares(w: World, frame: u64, items: &HashSet<Handle>) -> Option<Vec<(Handle, bool)>> {
    if items.is_empty() {
        return Some(Vec::new());
    }
    let mut cache = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let registry = cache.get_or_insert_with(|| Registry::new(w));
    if registry.world != w.ptr {
        *registry = Registry::new(w);
    }
    let ty = registry.ty;
    if ty == INVALID_ID || w.size(ty) != 64 {
        return Some(Vec::new());
    }
    let entity = registry.resolve(frame, || {
        let mut found = 0;
        w.each(ty, |h, _| found = h);
        found
    })?;
    let models = w.component::<Table<Handle, usize>>(entity, ty);
    if models.is_null() {
        registry.entity = 0;
        return None;
    }
    drop(cache);
    struct Release(*mut CRITICAL_SECTION);
    impl Drop for Release {
        fn drop(&mut self) {
            unsafe { LeaveCriticalSection(self.0) }
        }
    }
    // VMItem.IsWare is a byte at +0x498 for both qualified images. Never
    // block the ECS callback on a concurrent UI update.
    unsafe {
        let manager = field::<usize>(at(build().resources), 0);
        if manager == 0 {
            return None;
        }
        let ui = field::<usize>(manager, 0x130);
        if ui == 0 || !read(ui, 0x258 + size_of::<CRITICAL_SECTION>()) {
            return None;
        }
        let lock = (ui + 0x258) as *mut CRITICAL_SECTION;
        if TryEnterCriticalSection(lock) == 0 {
            return None;
        }
        let _guard = Release(lock);
        let table = &*models;
        if !table.valid(262144) {
            return None;
        }
        let mut result = Vec::with_capacity(items.len());
        for i in 0..table.keys.count as usize {
            let h = *table.keys.data.add(i);
            if !items.contains(&h) {
                continue;
            }
            let item = *table.values.data.add(i);
            if item == 0 || !read(item, 0x499) {
                continue;
            }
            let value = *((item + 0x498) as *const u8);
            if value <= 1 {
                result.push((h, value != 0));
            }
        }
        Some(result)
    }
}

fn resolve(w: World, id: Handle) -> Handle {
    if w.client == 0 {
        return 0;
    }
    unsafe {
        let client = field::<usize>(w.client, 0x98);
        if client == 0
            || field::<usize>(client, 0x480) != w.ptr
            || field::<usize>(client, 0x490) != client
        {
            return 0;
        }
        let map = field::<Table<Handle, Handle>>(client, 0x498);
        if !map.valid(1 << 20) || map.keys.count == 0 || map.heads.capacity == 0 {
            return 0;
        }
        let mut index = *map
            .heads
            .data
            .add((id % map.heads.capacity as u64) as usize);
        for _ in 0..map.keys.count.min(1024) {
            if index < 0 || index as u32 >= map.keys.count {
                break;
            }
            let i = index as usize;
            if *map.keys.data.add(i) == id {
                return *map.values.data.add(i);
            }
            index = *map.links.data.add(i);
        }
    }
    0
}

pub(crate) fn take_uses(w: World) -> Vec<(Handle, Handle)> {
    let batch = std::mem::take(&mut QUEUE.lock().unwrap_or_else(|e| e.into_inner()).items);
    if !CONSUME.active() {
        return Vec::new();
    }
    batch
        .into_iter()
        .filter_map(|entry| {
            let pair = (resolve(w, entry.actor), resolve(w, entry.item));
            (valid(pair.0) && valid(pair.1)).then_some(pair)
        })
        .collect()
}
pub(crate) fn clear_events() {
    *QUEUE.lock().unwrap_or_else(|e| e.into_inner()) = Queue::empty();
    *REGISTRY.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_query_per_callback_finds_late_and_replacement_registries() {
        let mut r = Registry {
            world: 1,
            ty: 3,
            frame: None,
            entity: 0,
        };
        assert_eq!(r.resolve(1, || 0), None);
        assert_eq!(r.resolve(1, || panic!("second owner queried again")), None);
        assert_eq!(r.resolve(2, || 51), Some(51));
        assert_eq!(r.resolve(3, || panic!("cached handle lost")), Some(51));
        r.entity = 0;
        assert_eq!(r.resolve(4, || 72), Some(72));
    }

    #[test]
    fn deduplicate_even_after_drain() {
        let mut q = Queue::empty();
        let event = Use {
            time: 1.,
            actor: 4,
            item: 6,
        };
        q.offer(event);
        q.items.clear();
        q.offer(event);
        q.offer(Use {
            time: f64::NAN,
            ..event
        });
        assert!(q.items.is_empty());
        for n in 2..520 {
            q.offer(Use {
                time: n as f64,
                ..event
            });
        }
        assert_eq!(q.items.len(), 64);
    }
}
