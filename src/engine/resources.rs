//! Virtual file reader and resource paths.
use super::*;
use windows_sys::Win32::System::Threading::{ReleaseSRWLockShared, TryAcquireSRWLockShared};
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PathArg {
    bytes: [u8; 16],
    size: u32,
    capacity: u32,
}
impl PathArg {
    unsafe fn text(&self) -> Option<String> {
        if self.size == 0 || self.size > self.capacity || self.size > 2048 {
            return None;
        }
        let ptr = if self.capacity < 16 {
            self.bytes.as_ptr() as usize
        } else {
            usize::from_ne_bytes(self.bytes[..8].try_into().ok()?)
        };
        if !read(ptr, self.size as usize) {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(ptr as _, self.size as usize) };
        std::str::from_utf8(bytes)
            .ok()
            .map(|s| s.replace('\\', "/"))
    }
}
pub(crate) fn relative(path: &str) -> Option<&str> {
    let path = path
        .split_once("/Data/")
        .or_else(|| path.split_once("/data/"))
        .map_or(path, |p| p.1);
    (path.starts_with("Public/")
        && !path.contains("..")
        && !path.contains([':', '\0'])
        && !path.ends_with('/'))
    .then_some(path)
}
fn source(id: &str, kind: u32) -> Option<String> {
    resource(id, kind, |ptr| unsafe { field::<PathArg>(ptr, 8).text() })
}
pub(super) fn resource<T>(
    id: &str,
    kind: u32,
    inspect: impl FnOnce(usize) -> Option<T>,
) -> Option<T> {
    let mut name = Name::make(id);
    let value = resource_key(name, kind, inspect);
    name.release();
    value
}
fn resource_key<T>(name: Name, kind: u32, inspect: impl FnOnce(usize) -> Option<T>) -> Option<T> {
    if name.id == u32::MAX {
        return None;
    }
    unsafe {
        let manager = field::<usize>(at(build().resources), 0);
        if manager == 0 {
            return None;
        }
        let mut set = field::<usize>(manager, 0x20);
        if set == 0 {
            return None;
        }
        if field::<u32>(set, 0x130) == 0 {
            set = field(manager, 0x28);
        }
        if set == 0 {
            return None;
        }
        let bank = field::<usize>(set, 0x10 + kind as usize * 8);
        if !read(bank, 48) || field::<u32>(bank, 0x28) != kind {
            return None;
        }
        let lock = (bank + 0x20) as *mut _;
        let mut result = None;
        if TryAcquireSRWLockShared(lock) {
            let size = field::<u32>(bank, 8);
            let table = field::<usize>(bank, 16);
            if (1..=4_000_000).contains(&size) && table != 0 && field::<u32>(bank, 24) > 0 {
                let mut entry = field::<usize>(table, 8 * (name.id % size) as usize);
                for _ in 0..1024 {
                    if entry == 0 {
                        break;
                    }
                    let resource = field::<usize>(entry, 16);
                    if field::<u32>(entry, 8) == name.id
                        && resource != 0
                        && field::<u32>(resource, 32) == name.id
                    {
                        result = inspect(resource);
                        break;
                    }
                    entry = field(entry, 0);
                }
            }
            ReleaseSRWLockShared(lock);
        }
        result
    }
}
pub(crate) fn verified_timeline(id: &str, expected_size: usize, expected_crc: u32) -> bool {
    {
        let Some(path) = source(id, 17) else {
            return false;
        };
        let Some(rel) = relative(&path) else {
            return false;
        };
        file(rel, expected_size).is_some_and(|bytes| {
            bytes.len() == expected_size && crc32fast::hash(&bytes) == expected_crc
        })
    }
}
fn file(rel: &str, max: usize) -> Option<Vec<u8>> {
    unsafe {
        let api = &build().reader;
        let root = field::<usize>(at(api.roots), 8);
        if !read(root, 24) {
            return None;
        }
        let root = field::<PathArg>(root, 0).text()?;
        let path = format!("{}/{rel}\0", root.trim_end_matches('/'));
        let size = (path.len() - 1) as u32;
        if !(16..=4096).contains(&size) {
            return None;
        }
        let mut arg = PathArg {
            size,
            capacity: size,
            ..Default::default()
        };
        arg.bytes[..8].copy_from_slice(&(path.as_ptr() as usize).to_ne_bytes());
        // FileReader and its scratch allocation are owned by the game.
        let mut storage = [0usize; 18];
        let file = storage.as_mut_ptr() as usize;
        let open: unsafe extern "system" fn(usize, *const PathArg, u32, u32) -> usize =
            std::mem::transmute(at(api.open));
        let close: unsafe extern "system" fn(usize) = std::mem::transmute(at(api.close));
        let release: unsafe extern "system" fn(usize) = std::mem::transmute(at(api.release));
        open(file, &arg, 2, 0);
        let bytes = (field::<u8>(file, 0) != 0
            && (1..=max).contains(&storage[3])
            && read(storage[1], storage[3]))
        .then(|| std::slice::from_raw_parts(storage[1] as *const u8, storage[3]).to_vec());
        close(file);
        release(file + 0x28);
        bytes
    }
}
