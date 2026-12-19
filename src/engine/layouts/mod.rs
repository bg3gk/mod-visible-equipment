//! ABI views and ownership of game-allocated buffers. These values model
//! existing objects. A bitwise copy does not acquire string or buffer ownership.

mod visual;
use super::{Handle, at, base, build, field, memory::plausible, read};
use std::mem::transmute;
use std::ptr;
pub use visual::*;

#[repr(C)]
#[derive(Default, Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct Guid {
    pub data: [u8; 16],
}
impl Guid {
    pub fn text(&self) -> String {
        const ORDER: [usize; 16] = [3, 2, 1, 0, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14];
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(36);
        for (i, index) in ORDER.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                out.push('-')
            }
            let byte = self.data[*index] as usize;
            out.push(HEX[byte >> 4] as char);
            out.push(HEX[byte & 15] as char);
        }
        out
    }
}

pub struct Allocator {
    pool: usize,
}

impl Allocator {
    pub fn new() -> Self {
        if base() == 0 {
            return Self { pool: 0 };
        }
        let pool: unsafe extern "system" fn() -> usize =
            unsafe { transmute(at(build().allocator)) };
        Self {
            pool: unsafe { pool() },
        }
    }
    pub fn allocate(&self, n: usize) -> usize {
        if self.pool == 0 || n == 0 || n > isize::MAX as usize {
            return 0;
        }
        let alloc: unsafe extern "system" fn(usize, usize, i32, i32, Handle) -> usize =
            unsafe { transmute(at(build().alloc)) };
        unsafe { alloc(self.pool, n, 2, 0, 8) }
    }
    /// # Safety
    /// The caller must exclusively own this block from the same game pool.
    pub unsafe fn release(&self, p: usize) {
        if p == 0 || self.pool == 0 {
            return;
        }
        let free: unsafe extern "system" fn(usize, usize) = unsafe { transmute(at(build().free)) };
        unsafe { free(self.pool, p) }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct Array<T> {
    pub data: *mut T,
    pub capacity: u32,
    pub count: u32,
}
impl<T> Default for Array<T> {
    fn default() -> Self {
        Self {
            data: ptr::null_mut(),
            capacity: 0,
            count: 0,
        }
    }
}

fn buffer<T>(p: *mut T, n: u32) -> bool {
    n == 0
        || (p.is_aligned()
            && (n as usize)
                .checked_mul(size_of::<T>())
                .is_some_and(|len| plausible(p as usize, len)))
}
impl<T> Array<T> {
    pub fn valid(&self, limit: u32) -> bool {
        self.count <= self.capacity && self.capacity <= limit && buffer(self.data, self.capacity)
    }
    /// # Safety
    /// The engine owns this slice. No reallocations or writes while borrowed.
    pub unsafe fn view(&self) -> &[T] {
        if self.count == 0 || !self.valid(65536) {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(self.data, self.count as usize) }
    }
}
impl<T: Copy> Array<T> {
    /// # Safety
    /// This array exclusively owns its current allocation in the game pool.
    pub unsafe fn reserve(&mut self, alloc: &Allocator, n: u32) -> bool {
        if !self.valid(65536) || n > 65536 {
            return false;
        }
        if self.capacity >= n {
            return true;
        }
        let Some(bytes) = (n as usize).checked_mul(size_of::<T>()) else {
            return false;
        };
        let next = alloc.allocate(bytes) as *mut T;
        if next.is_null() {
            return false;
        }
        unsafe {
            if self.count != 0 {
                ptr::copy_nonoverlapping(self.data, next, self.count as usize)
            }
            alloc.release(self.data as usize);
        }
        self.data = next;
        self.capacity = n;
        true
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct Fixed<T> {
    pub data: *mut T,
    pub capacity: u32,
    pub padding: u32,
}
impl<T> Default for Fixed<T> {
    fn default() -> Self {
        Self {
            data: ptr::null_mut(),
            capacity: 0,
            padding: 0,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct Table<K, V> {
    pub heads: Fixed<i32>,
    pub links: Array<i32>,
    pub keys: Array<K>,
    pub values: Fixed<V>,
}
impl<K, V> Default for Table<K, V> {
    fn default() -> Self {
        Self {
            heads: Fixed::default(),
            links: Array::default(),
            keys: Array::default(),
            values: Fixed::default(),
        }
    }
}
impl<K, V> Table<K, V> {
    pub fn valid(&self, limit: u32) -> bool {
        self.keys.valid(limit)
            && self.links.valid(limit)
            && self.keys.count == self.links.count
            && self.keys.count <= self.values.capacity
            && self.values.capacity <= limit
            && buffer(self.values.data, self.values.capacity)
            && buffer(self.heads.data, self.heads.capacity)
            && (self.keys.count == 0 || self.heads.capacity != 0)
            && self.heads.capacity <= limit.saturating_mul(8).max(512)
    }
}
impl<K: PartialEq, V> Table<K, V> {
    /// # Safety
    /// The table and its buffers must remain live throughout this operation.
    pub unsafe fn index(&self, key: K) -> i32 {
        if !self.valid(65536) {
            return -1;
        }
        unsafe { self.keys.view() }
            .iter()
            .position(|k| *k == key)
            .map_or(-1, |i| i as i32)
    }
    /// # Safety
    /// The result is invalidated by a map update or the end of the callback.
    pub unsafe fn find(&self, key: K) -> *mut V {
        let i = unsafe { self.index(key) };
        if i < 0 {
            ptr::null_mut()
        } else {
            unsafe { self.values.data.add(i as usize) }
        }
    }
}
impl<K: Copy + Into<u64> + PartialEq, V: Copy> Table<K, V> {
    // Integer keys are hashed by their value. In the last link
    // BG3 encodes the originating bucket as -2 - bucket.
    unsafe fn reindex(&mut self) {
        unsafe {
            ptr::write_bytes(self.heads.data, 0xff, self.heads.capacity as usize);
            for (i, &key) in self.keys.view().iter().enumerate() {
                let bucket = (key.into() % u64::from(self.heads.capacity)) as usize;
                let prev = self.heads.data.add(bucket);
                self.links
                    .data
                    .add(i)
                    .write(if *prev < 0 { -2 - bucket as i32 } else { *prev });
                prev.write(i as i32);
            }
        }
    }
    /// # Safety
    /// The caller must have unique access to a game-owned ItemSlot map.
    pub unsafe fn erase(&mut self, key: K) -> bool {
        let i = unsafe { self.index(key) };
        if i < 0 {
            return false;
        }
        self.keys.count -= 1;
        self.links.count -= 1;
        let last = self.keys.count as usize;
        unsafe {
            self.keys
                .data
                .add(i as usize)
                .write(*self.keys.data.add(last));
            self.values
                .data
                .add(i as usize)
                .write(*self.values.data.add(last));
            self.reindex();
        }
        true
    }
    /// # Safety
    /// All four buffers must belong exclusively to this map in the game pool.
    pub unsafe fn insert(&mut self, key: K, value: V, alloc: &Allocator) -> bool {
        if !self.valid(256) || self.keys.count >= 32 || !unsafe { self.find(key) }.is_null() {
            return false;
        }
        let n = self.keys.count + 1;
        unsafe {
            if !self.keys.reserve(alloc, n + 3) || !self.links.reserve(alloc, n + 3) {
                return false;
            }
            if self.values.capacity < n {
                let mut values = Array {
                    data: self.values.data,
                    capacity: self.values.capacity,
                    count: self.keys.count,
                };
                if !values.reserve(alloc, n + 3) {
                    return false;
                }
                self.values.data = values.data;
                self.values.capacity = values.capacity;
            }
            if self.heads.capacity == 0 {
                let p = alloc.allocate(37 * size_of::<i32>()) as *mut i32;
                if p.is_null() {
                    return false;
                }
                self.heads.data = p;
                self.heads.capacity = 37;
            }
            self.values.data.add(self.keys.count as usize).write(value);
            self.keys.data.add(self.keys.count as usize).write(key);
            self.keys.count = n;
            self.links.count = n;
            self.reindex();
        }
        true
    }
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct Text {
    ptr: *const u8,
    length: i32,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Name {
    pub id: u32,
}
impl Default for Name {
    fn default() -> Self {
        Self { id: u32::MAX }
    }
}
impl Name {
    pub fn text(&self) -> String {
        if self.id == u32::MAX || base() == 0 {
            return String::new();
        }
        let mut text = Text::default();
        let resolve: unsafe extern "system" fn(*const Name, *mut Text) -> *mut Text =
            unsafe { transmute(at(build().resolve)) };
        unsafe { resolve(self, &mut text) };
        if !(1..2048).contains(&text.length) || !read(text.ptr as usize, text.length as usize) {
            return String::new();
        }
        let bytes = unsafe { std::slice::from_raw_parts(text.ptr, text.length as usize) };
        String::from_utf8_lossy(bytes).into_owned()
    }
    pub fn table() -> usize {
        if base() == 0 {
            return 0;
        }
        let root = unsafe { field::<usize>(at(build().strings), 0) };
        if !plausible(root, 0xc608) {
            0
        } else {
            root + 0xc600
        }
    }
    /// Creates one owned reference. Transfer it to the engine or call release.
    pub fn make(value: &str) -> Self {
        let mut name = Self::default();
        let table = Self::table();
        if table != 0 && !value.is_empty() && value.len() < 2047 {
            let input = Text {
                ptr: value.as_ptr(),
                length: value.len() as i32,
            };
            let create: unsafe extern "system" fn(usize, *mut u32, *const Text) -> usize =
                unsafe { transmute(at(build().create)) };
            unsafe { create(table, &mut name.id, &input) };
        }
        name
    }
    pub fn retain(&self) {
        if self.id == u32::MAX || base() == 0 {
            return;
        }
        let inc: unsafe extern "system" fn(u32) = unsafe { transmute(at(build().inc)) };
        unsafe { inc(self.id) }
    }
    pub fn release(&mut self) {
        if self.id == u32::MAX {
            return;
        }
        let table = Self::table();
        if table == 0 {
            return;
        }
        let dec: unsafe extern "system" fn(usize, *mut u32) = unsafe { transmute(at(build().dec)) };
        unsafe { dec(table, &mut self.id) };
        self.id = u32::MAX;
    }
    pub fn assign(&mut self, value: Self) {
        if self.id != value.id {
            value.retain();
            self.release();
            self.id = value.id;
        }
    }
}

#[repr(C)]
#[derive(Default, Copy, Clone, Debug)]
pub struct Item {
    pub item: Handle,
    pub flags: u32,
}
#[repr(C)]
#[derive(Default, Copy, Clone, Debug)]
pub struct Inventory {
    pub inventories: Array<Handle>,
    pub primary: Handle,
}
#[repr(C)]
#[derive(Default, Copy, Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub item: Handle,
    pub drawn: u8,
    pub weapon: u8,
}

pub type Visible = Table<u8, Row>;
pub type Container = Table<u16, Item>;

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct EquipmentSlot {
    pub item: Handle,
    pub parts: Array<Handle>,
    pub request: usize,
    pub visual_data: [u8; 0x58],
    pub has_data: u8,
    pub padding: [u8; 7],
    pub loaded: u8,
}
#[repr(C)]
#[derive(Default, Copy, Clone, Debug)]
pub struct Equipment {
    pub entity: Handle,
    pub slots: Table<u8, EquipmentSlot>,
}

/// The game's small-string allocator uses a 32-bit length even on x64.
#[repr(C, align(8))]
#[derive(Default, Copy, Clone, Debug)]
pub struct GameString {
    pub local: [u8; 16],
    pub length: u32,
    pub capacity: u32,
}
impl GameString {
    pub fn view(&self) -> String {
        if self.length == 0 || self.length > self.capacity || self.length > 1024 {
            return String::new();
        }
        let len = self.length as usize;
        let data = if self.capacity < 16 {
            &self.local[..len]
        } else {
            let remote = usize::from_ne_bytes(self.local[..8].try_into().unwrap());
            if !read(remote, len) {
                return String::new();
            }
            unsafe { std::slice::from_raw_parts(remote as *const u8, len) }
        };
        String::from_utf8_lossy(data).into_owned()
    }
}

const _: () = {
    assert!(size_of::<Visible>() == 64 && size_of::<Row>() == 16);
    assert!(size_of::<EquipmentSlot>() == 0x88);
    assert!(size_of::<GameString>() == 24);
    assert!(size_of::<Name>() == 4 && size_of::<Guid>() == 16);
};
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn narrow_game_types_and_guid_byte_order() {
        let g = Guid {
            data: [
                0x3a, 0xdd, 0xc6, 0xfa, 0xeb, 0x6c, 0xfc, 0x40, 0xe8, 0x91, 0x39, 0x6f, 0x3c, 0xc3,
                0x8a, 0xd9,
            ],
        };
        assert_eq!(g.text(), "fac6dd3a-6ceb-40fc-91e8-6f39c33cd98a");
        let mut text = GameString {
            local: *b"Example         ",
            length: 7,
            capacity: 15,
        };
        assert_eq!(text.view(), "Example");
        text.length = 16;
        assert_eq!(text.view(), "");
        assert!(
            !Array::<u8> {
                data: ptr::null_mut(),
                capacity: 1,
                count: 0
            }
            .valid(16)
        );
    }
    #[test]
    fn item_table_preserves_collision_chain() {
        let mut keys = [0u8; 8];
        let mut heads = [-1i32; 3];
        let mut links = [-1i32; 8];
        let mut values = [0u32; 8];
        let mut t = Table {
            keys: Array {
                data: keys.as_mut_ptr(),
                capacity: 8,
                count: 0,
            },
            links: Array {
                data: links.as_mut_ptr(),
                capacity: 8,
                count: 0,
            },
            heads: Fixed {
                data: heads.as_mut_ptr(),
                capacity: 3,
                padding: 0,
            },
            values: Fixed {
                data: values.as_mut_ptr(),
                capacity: 8,
                padding: 0,
            },
        };
        // No native allocation in this test. Existing buffers are large enough.
        let a = Allocator { pool: 0 };
        unsafe {
            assert!(t.insert(3, 10, &a));
            assert!(t.insert(6, 20, &a));
            assert!(t.insert(5, 30, &a));
            assert!(!t.insert(5, 40, &a));
            assert_eq!(heads, [1, -1, 2]);
            assert_eq!(links[..3], [-2, 0, -4]);
            assert!(t.erase(3));
            assert!(!t.erase(3));
            assert_eq!(heads, [1, -1, 0]);
            assert_eq!(links[..2], [-4, -2]);
            assert_eq!(*t.find(5), 30);
            assert_eq!(*t.find(6), 20);
        }
    }
}
