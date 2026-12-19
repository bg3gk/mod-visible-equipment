//! Check whole spans including adjoining committed regions. A page check is
//! not a lifetime guarantee. Native callers must hold the client's phase and
//! validate the object's type before treating these bytes as a typed value.

use windows_sys::Win32::System::{
    Memory::*,
    ProcessStatus::{K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION},
    Threading::GetCurrentProcess,
};

#[inline]
pub(super) fn plausible(p: usize, n: usize) -> bool {
    p >= 0x10000 && n != 0 && p.checked_add(n).is_some_and(|end| end <= 1 << 47)
}

// VirtualQuery walks all identically protected pages up to the end of the
// allocation. The renderer can use several hundred MiB per allocation. For
// a small field query just its resident pages in one call. Never cache these
// permissions beyond this access. Cold pages still need the region query.
const PAGE: usize = 4096; // x64
fn resident(p: usize, end: usize, access: u32) -> Option<bool> {
    let first = p & !(PAGE - 1);
    let count = (end - first).div_ceil(PAGE);
    if count > 8 {
        return None;
    }
    let mut info = [PSAPI_WORKING_SET_EX_INFORMATION::default(); 8];
    let pages = &mut info[..count];
    for (i, page) in pages.iter_mut().enumerate() {
        page.VirtualAddress = (first + i * PAGE) as _;
    }
    let ok = unsafe {
        K32QueryWorkingSetEx(
            GetCurrentProcess(),
            pages.as_mut_ptr().cast(),
            size_of_val(pages) as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    for page in pages {
        // PSAPI_WORKING_SET_EX_BLOCK on Windows x64. The Valid bit selects
        // this layout. Win32Protection occupies the following bits 4..14.
        let bits = unsafe { page.VirtualAttributes.Flags };
        if bits & 1 == 0 {
            return None;
        }
        let protection = ((bits >> 4) & 0x7ff) as u32;
        if protection & PAGE_GUARD != 0 || protection & access == 0 {
            return Some(false);
        }
    }
    Some(true)
}

fn accessible(p: usize, n: usize, writing: bool) -> bool {
    if !plausible(p, n) {
        return false;
    }
    let end = p + n;
    let mut access =
        PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY;
    if !writing {
        access |= PAGE_READONLY | PAGE_EXECUTE_READ
    }
    resident(p, end, access).unwrap_or_else(|| regions(p, end, access))
}

fn regions(mut p: usize, end: usize, access: u32) -> bool {
    while p < end {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        if unsafe { VirtualQuery(p as _, &mut info, size_of_val(&info)) } == 0
            || info.State != MEM_COMMIT
            || info.Protect & PAGE_GUARD != 0
            || info.Protect & access == 0
        {
            return false;
        }
        let Some(next) = (info.BaseAddress as usize).checked_add(info.RegionSize) else {
            return false;
        };
        if next <= p {
            return false;
        }
        p = next;
    }
    true
}

pub fn read(ptr: usize, n: usize) -> bool {
    accessible(ptr, n, false)
}
pub(crate) fn writable(ptr: usize, n: usize) -> bool {
    accessible(ptr, n, true)
}

/// Read a potentially unaligned game field when zero is a meaningful value.
/// # Safety
/// The caller must keep the object stable and ensure that a readable
/// field holds a valid representation of T.
pub(super) unsafe fn try_field<T: Copy>(ptr: usize, offset: usize) -> Option<T> {
    let p = ptr.checked_add(offset)?;
    (ptr != 0 && read(p, size_of::<T>())).then(|| unsafe { (p as *const T).read_unaligned() })
}

/// Read a potentially unaligned game field. Invalid ranges return zero.
/// # Safety
/// Caller must supply a live, stable object and a Copy type admitting both
/// the stored bytes and an all-zero representation. Use u8 for native bools.
pub unsafe fn field<T: Copy>(ptr: usize, offset: usize) -> T {
    unsafe { try_field(ptr, offset).unwrap_or_else(|| std::mem::zeroed()) }
}

/// # Safety
/// Caller must own the field for this phase, with no outstanding borrows.
#[cfg(test)]
unsafe fn write<T: Copy>(ptr: usize, offset: usize, value: T) -> bool {
    if ptr != 0
        && let Some(p) = ptr.checked_add(offset)
        && writable(p, size_of::<T>())
    {
        unsafe { (p as *mut T).write_unaligned(value) };
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_entire_span_and_rejects_bad_addresses() {
        assert!(!read(0, 1));
        assert!(!read(usize::MAX - 1, 8));
        unsafe {
            let allocation = VirtualAlloc(
                std::ptr::null(),
                8192,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!allocation.is_null());
            let p = allocation as usize;
            assert!(write(p, 4095, 0xabcd_u16));
            let mut original = 0;
            assert_ne!(
                VirtualProtect((p + 4096) as _, 4096, PAGE_READONLY, &mut original),
                0
            );
            assert_eq!(field::<u16>(p, 4095), 0xabcd);
            assert!(!write(p, 4095, 0xdead_u16));
            assert_ne!(
                VirtualProtect((p + 4096) as _, 4096, PAGE_NOACCESS, &mut original),
                0
            );
            assert!(!read(p + 4095, 2));
            assert_eq!(try_field::<u8>(p, 4096), None);
            assert_eq!(try_field::<u8>(p, 0), Some(0));
            assert_ne!(
                VirtualProtect(
                    (p + 4096) as _,
                    4096,
                    PAGE_READWRITE | PAGE_GUARD,
                    &mut original
                ),
                0
            );
            assert!(!read(p + 4095, 2));
            assert!(!writable(p + 4095, 2));
            assert!(read(p, 4096));
            assert_ne!(VirtualFree(allocation, 0, MEM_RELEASE), 0);
        }
    }
    #[test]
    #[ignore = "manual performance probe with a 128 MiB fully resident arena"]
    fn large_arena_probe() {
        use std::{hint::black_box, time::Instant};
        const BYTES: usize = 128 << 20;
        unsafe {
            let allocation = VirtualAlloc(
                std::ptr::null(),
                BYTES,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!allocation.is_null());
            std::ptr::write_bytes(allocation.cast::<u8>(), 0x2a, BYTES);
            let p = allocation as usize;
            assert_eq!(resident(p, p + 8, PAGE_READWRITE), Some(true));
            let started = Instant::now();
            for _ in 0..64 {
                assert!(regions(black_box(p), p + 8, PAGE_READWRITE))
            }
            let old = started.elapsed() / 64;
            let started = Instant::now();
            for _ in 0..25_000 {
                assert!(read(black_box(p), 8))
            }
            let new = started.elapsed() / 25_000;
            println!(
                "128 MiB resident allocation, checked 8-byte load: regions {old:?}, resident {new:?}"
            );
            assert_ne!(VirtualFree(allocation, 0, MEM_RELEASE), 0);
        }
    }
}
