//! Adapter for verified BG3 client call sites.
//! Only a complete, aligned atomic change may publish a callback.
use crate::engine::{at, read};
use gatekit_sdk::bindings as host;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering};
use windows_sys::Win32::System::{
    Diagnostics::Debug::FlushInstructionCache, Memory::*, Threading::GetCurrentProcess,
};

/// A successful publication can have callers already in flight at detach.
/// Keep just one forwarding relay per static site for the pinned DLL lifetime.
pub(super) struct Site {
    pub rva: u32,
    target: u32,
    relay: Option<usize>,
}
impl Site {
    pub fn new(rva: u32, target: u32) -> Self {
        Self {
            rva,
            target,
            relay: None,
        }
    }

    fn destination(&self) -> Option<usize> {
        let site = at(self.rva);
        if !read(site, 5) || unsafe { *(site as *const u8) } != 0xe8 {
            return None;
        }
        let offset = unsafe { ((site + 1) as *const i32).read_unaligned() };
        (site + 5).checked_add_signed(offset as isize)
    }
    pub fn apply(&mut self, callback: usize, action: u32) -> i32 {
        let Some(api) = super::abi::api() else {
            return host::UNCERTAIN;
        };
        let site = at(self.rva);
        let target = at(self.target);
        if !api.code.contains(&site)
            || !api.code.contains(&target)
            || !api.code.contains(&(site + 4))
        {
            return host::REJECTED;
        }
        let Some(current) = self.destination() else {
            return if action == host::ATTACH {
                host::REJECTED
            } else {
                host::UNCERTAIN
            };
        };
        let ours = self.relay == Some(current);
        if let Some(relay) = self.relay
            && !valid_relay(relay, callback)
        {
            return host::UNCERTAIN;
        }
        match action {
            host::ATTACH if current == target => {}
            host::VERIFY if ours => return host::OK,
            host::DETACH | host::VERIFY_GONE if !ours => return host::OK,
            host::DETACH => {}
            _ => return host::REJECTED,
        }
        let Some(layout) = Layout::checked(site, target) else {
            return host::REJECTED;
        };
        let fresh = self.relay.is_none();
        let relay = match self.relay {
            Some(address) => address,
            None => {
                let Some(address) = allocate(site, layout.within, callback) else {
                    return host::REJECTED;
                };
                address
            }
        };
        let next = if action == host::ATTACH {
            relay
        } else {
            target
        };
        let status = layout.exchange(site, current, next);
        if fresh {
            if status == host::REJECTED {
                if unsafe { VirtualFree((relay - layout.within) as _, 0, MEM_RELEASE) } == 0 {
                    return host::UNCERTAIN;
                }
            } else {
                self.relay = Some(relay);
            }
        }
        status
    }
}

const FORWARD: &[u8; 7] = include_bytes!(concat!(env!("OUT_DIR"), "/ve_forward.bin"));
const RELAY_SIZE: usize = FORWARD.len() + size_of::<usize>();

// The checked rustc output is a single indirect tail transfer. It must not
// introduce a return address or disturb the caller's nonvolatile registers.
static LEAF: LazyLock<bool> = LazyLock::new(|| {
    format!("{:x}", Sha256::digest(FORWARD))
        == "40199fb609cb7c02dd1d1201359102f40f14cb34222903453fbf49194a0b5f74"
});

fn valid_relay(address: usize, callback: usize) -> bool {
    read(address, RELAY_SIZE)
        && unsafe {
            std::slice::from_raw_parts(address as *const u8, FORWARD.len()) == FORWARD
                && ((address + FORWARD.len()) as *const usize).read_unaligned() == callback
        }
}

struct Layout {
    offset: usize,
    narrow: bool,
    tail: bool,
    half: bool,
    wide: bool,
    within: usize,
}
impl Layout {
    fn checked(site: usize, target: usize) -> Option<Self> {
        let offset = (site + 1) % 8;
        let narrow = offset.is_multiple_of(4);
        // One verified E8 displacement starts at byte 15 of a 16-byte word.
        // A 256-aligned target and the page-aligned relay have identical low
        // bytes. Leave that byte untouched and exchange only the aligned tail.
        let tail = (site + 1) % 16 == 15
            && target.is_multiple_of(256)
            && read(site, 7)
            && unsafe { (site.wrapping_add(5) as *const u16).read_unaligned() == 0x05eb };
        // The Vulkan material batch ends its displacement two bytes into
        // the next aligned word. Match the original destination's low 16 bits
        // inside our reservation so only the high half needs to change.
        let half = (site + 1) % 16 == 14
            && read(site, 10)
            && unsafe { (site as *const [u8; 10]).as_ref() }
                .is_some_and(|s| s[5..] == [0xe9, 0xa7, 4, 0, 0]);
        let within = if half { target & 0xffff } else { 0 };
        let wide = offset > 4 && !tail && !half;
        // The verified DX11 draw call crosses an 8-byte boundary. Require its
        // four displacement bytes to fit a single, aligned 16-byte transaction.
        if (wide && ((site + 1) % 16 > 12 || !std::is_x86_feature_detected!("cmpxchg16b")))
            || !read(site, 5)
        {
            return None;
        }

        Some(Self {
            offset,
            narrow,
            tail,
            half,
            wide,
            within,
        })
    }
    fn exchange(&self, site: usize, current: usize, next: usize) -> i32 {
        let Self {
            offset,
            narrow,
            tail,
            half,
            wide,
            ..
        } = *self;
        let Ok(from) = i32::try_from(current as i64 - (site + 5) as i64) else {
            return host::REJECTED;
        };
        let Ok(to) = i32::try_from(next as i64 - (site + 5) as i64) else {
            return host::REJECTED;
        };
        let (from, to) = (from as u32, to as u32);
        unsafe {
            if !read(site, 5)
                || *(site as *const u8) != 0xe8
                || ((site + 1) as *const u32).read_unaligned() != from
            {
                return host::REJECTED;
            }
            let mut previous = 0;
            let width = if half {
                2
            } else if narrow || tail {
                4
            } else if wide {
                16
            } else {
                8
            };
            let address = (site + 1 + usize::from(tail) + 2 * usize::from(half)) & !(width - 1);
            let word = address as *mut std::ffi::c_void;

            if VirtualProtect(word, width, PAGE_EXECUTE_READWRITE, &mut previous) == 0 {
                return host::REJECTED;
            }
            let installed = if half {
                replace_high(
                    &*word.cast::<AtomicU16>(),
                    *(site as *const [u8; 3]),
                    from,
                    to,
                )
            } else if tail {
                replace_tail(
                    &*word.cast::<AtomicU32>(),
                    (site as *const u16).read_unaligned(),
                    from,
                    to,
                )
            } else if narrow {
                (*word.cast::<AtomicU32>())
                    .compare_exchange(from, to, Ordering::SeqCst, Ordering::Relaxed)
                    .is_ok()
            } else if wide {
                replace_wide(word.cast::<u128>(), site + 1 - address, from, to)
            } else {
                let value = &*word.cast::<AtomicU64>();
                let old = value.load(Ordering::Acquire);
                let shift = 8 * offset;
                let new = (old & !((u32::MAX as u64) << shift)) | ((to as u64) << shift);
                ((old >> (shift - 8)) as u8 == 0xe8)
                    && ((old >> shift) as u32 == from)
                    && value
                        .compare_exchange(old, new, Ordering::SeqCst, Ordering::Relaxed)
                        .is_ok()
            };
            let mut out = 0;

            let restored = VirtualProtect(word, width, previous, &mut out) != 0;
            let flushed =
                !installed || FlushInstructionCache(GetCurrentProcess(), site as _, 5) != 0;
            if !restored || !flushed {
                crate::log("Cannot verify protected call-site transition");
                host::UNCERTAIN
            } else if installed {
                host::OK
            } else {
                host::REJECTED
            }
        }
    }
}

fn allocate(site: usize, within: usize, callback: usize) -> Option<usize> {
    if !*LEAF {
        return None;
    }
    let length = (within + RELAY_SIZE).next_multiple_of(4096);
    unsafe {
        let mut start = site.saturating_sub(0x7ffe0000).max(65536);
        let mut info = MEMORY_BASIC_INFORMATION::default();
        let allocation = loop {
            if start >= site + 0x7ffe0000
                || VirtualQuery(start as _, &mut info, size_of_val(&info)) == 0
            {
                return None;
            }
            let end = info.BaseAddress as usize + info.RegionSize;
            if end <= start {
                return None;
            }
            let block = (start + 65535) & !65535;
            if info.State == MEM_FREE && block + length <= end && block < site + 0x7fff0000 {
                let page =
                    VirtualAlloc(block as _, length, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
                if !page.is_null() {
                    break page;
                }
            }
            start = end;
        };
        let relay = allocation.byte_add(within);
        std::ptr::copy_nonoverlapping(FORWARD.as_ptr(), relay.cast(), FORWARD.len());
        relay
            .byte_add(FORWARD.len())
            .cast::<usize>()
            .write_unaligned(callback);
        let mut previous = 0;

        if VirtualProtect(allocation, length, PAGE_EXECUTE_READ, &mut previous) == 0
            || FlushInstructionCache(GetCurrentProcess(), relay, RELAY_SIZE) == 0
        {
            VirtualFree(allocation, 0, MEM_RELEASE);
            return None;
        }
        Some(relay as usize)
    }
}

fn replace_high(word: &AtomicU16, head: [u8; 3], from: u32, to: u32) -> bool {
    head[0] == 0xe8
        && u16::from_le_bytes([head[1], head[2]]) == from as u16
        && from as u16 == to as u16
        && word
            .compare_exchange(
                (from >> 16) as u16,
                (to >> 16) as u16,
                Ordering::SeqCst,
                Ordering::Relaxed,
            )
            .is_ok()
}

fn replace_tail(word: &AtomicU32, head: u16, from: u32, to: u32) -> bool {
    head == (0xe8 | ((from as u16) << 8))
        && from as u8 == to as u8
        && word
            .compare_exchange(
                (from >> 8) | 0xeb00_0000,
                (to >> 8) | 0xeb00_0000,
                Ordering::SeqCst,
                Ordering::Relaxed,
            )
            .is_ok()
}

/// Caller checks CPU support, address alignment and temporary page access.
#[target_feature(enable = "cmpxchg16b")]
unsafe fn replace_wide(addr: *mut u128, offset: usize, from: u32, to: u32) -> bool {
    use core::arch::x86_64::cmpxchg16b;
    if !(1..=12).contains(&offset) || !addr.is_aligned() {
        return false;
    }
    let old = unsafe { cmpxchg16b(addr, 0, 0, Ordering::SeqCst, Ordering::Acquire) };
    let shift = 8 * offset;
    if (old >> (shift - 8)) as u8 != 0xe8 || (old >> shift) as u32 != from {
        return false;
    }
    let new = (old & !((u32::MAX as u128) << shift)) | ((to as u128) << shift);
    unsafe { cmpxchg16b(addr, old, new, Ordering::SeqCst, Ordering::Acquire) == old }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Let the native linker resolve the actual Rust object, independently
    // of the in-memory layout. No game or executable test page is required.
    #[link(name = "ve_forward.obj", kind = "static", modifiers = "+verbatim")]
    unsafe extern "C" {}

    #[test]
    fn compiled_leaves_forward_all_six_signatures_once() {
        use std::sync::atomic::AtomicUsize;
        #[repr(C, packed)]
        pub struct Slot<T>(T);
        const A: usize = 0x1_1234_5678;
        const B: usize = usize::MAX - 3;
        const C: usize = 0xfedc_ba98_7654_3210;
        static SEEN: AtomicUsize = AtomicUsize::new(0);

        macro_rules! check {
            ($abi:literal, $name:ident, $slot:ident, $index:literal,
             ($($arg:ident: $ty:ty = $value:expr),*) -> $ret:ty, $expected:expr) => {
                unsafe extern $abi {
                    fn $name($($arg: $ty),*) -> $ret;
                }
                #[unsafe(no_mangle)]
                pub static $slot: Slot<unsafe extern $abi fn($($ty),*) -> $ret> = {
                    unsafe extern $abi fn receive($($arg: $ty),*) -> $ret {
                        $(assert_eq!($arg, $value);)*
                        assert_eq!(SEEN.fetch_add(1, Ordering::SeqCst), $index);
                        $expected
                    }
                    Slot(receive)
                };
                assert_eq!(unsafe { $name($($value),*) }, $expected);
            }
        }
        assert!(*LEAF);
        check!("system", prepare, PREPARE, 0, (state: usize = A) -> (), ());
        check!("system", draw, DRAW, 1, (model: usize = A, buffer: usize = B) -> (), ());
        check!("system", batch, BATCH, 2, (model: usize = A, buffer: usize = B, count: u32 = u32::MAX) -> (), ());
        check!("C", update, UPDATE, 3, (predicate: usize = B) -> (), ());
        check!("C", notify, NOTIFY, 4, (queue: usize = A, item: usize = B, symbol: usize = C) -> (), ());
        check!("C", consume, CONSUME, 5, (this: usize = B, input: usize = C) -> usize, C);
        assert_eq!(SEEN.load(Ordering::SeqCst), 6);
    }

    #[test]
    fn a_mismatched_function_or_changed_leaf_cannot_validate() {
        let mut data = [0u8; RELAY_SIZE];
        let callback = usize::MAX - 7;
        data[..FORWARD.len()].copy_from_slice(FORWARD);
        data[FORWARD.len()..].copy_from_slice(&callback.to_ne_bytes());
        let address = data.as_ptr() as usize;
        assert!(valid_relay(address, callback));
        assert!(!valid_relay(address, callback + 1));
        data[0] ^= 1;
        assert!(!valid_relay(data.as_ptr() as usize, callback));
    }
    #[test]
    fn inert_fixture_restores_exact_caller_bytes_and_page_protection() {
        struct Page(*mut std::ffi::c_void);
        impl Drop for Page {
            fn drop(&mut self) {
                assert_ne!(unsafe { VirtualFree(self.0, 0, MEM_RELEASE) }, 0);
            }
        }
        // Only compare bytes in owned test storage. No code is executed.
        let page = Page(unsafe {
            VirtualAlloc(
                std::ptr::null(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        });
        assert!(!page.0.is_null());
        let base = page.0 as usize;
        let original = base + 0x200;
        for offset in [0x23, 0x31, 0x45, 0x5e, 0x6d] {
            if offset == 0x45 && !std::is_x86_feature_detected!("cmpxchg16b") {
                continue;
            }
            let target = original + if offset == 0x6d { 0x10000 } else { 0x100 };
            let site = base + offset;
            let mut bytes = [0x55; 128];
            bytes[offset] = 0xe8;
            bytes[offset + 1..offset + 5]
                .copy_from_slice(&((original - site - 5) as u32).to_le_bytes());
            if offset == 0x5e {
                bytes[offset + 5..offset + 7].copy_from_slice(&[0xeb, 5]);
            }
            if offset == 0x6d {
                bytes[offset + 5..offset + 10].copy_from_slice(&[0xe9, 0xa7, 4, 0, 0]);
            }
            let block = page.0.cast::<[u8; 128]>();
            unsafe { block.write(bytes) };
            let layout = Layout::checked(site, original).unwrap();
            assert_eq!(layout.exchange(site, original, target), host::OK);
            assert_eq!(layout.exchange(site, original, target), host::REJECTED);
            assert_eq!(layout.exchange(site, target, original), host::OK);
            assert_eq!(unsafe { block.read() }, bytes);
            let mut info = MEMORY_BASIC_INFORMATION::default();
            assert_ne!(
                unsafe { VirtualQuery(page.0, &mut info, size_of_val(&info)) },
                0
            );
            assert_eq!(info.Protect, PAGE_READWRITE);
        }
    }
    #[test]
    fn material_batch_keeps_the_two_low_bytes() {
        let high = super::AtomicU16::new(0x0043);
        let head = [0xe8, 0x9e, 0x85];
        let from = 0x0043859e;
        let to = 0x8100859e;
        assert!(!super::replace_high(&high, head, from, to + 1));
        assert!(!super::replace_high(&high, [0xe8, 0x9e, 0], from, to));
        assert!(super::replace_high(&high, head, from, to));
        assert!(!super::replace_high(&high, head, from, to));
        assert_eq!(high.into_inner(), 0x8100);
    }
    #[test]
    fn split_call_never_changes_prefix_or_jump() {
        let word = super::AtomicU32::new(0xeb00_422b);
        let from = 0x0042_2bbd;
        let to = 0x0f52_abbd;
        assert!(!super::replace_tail(&word, 0xbde8, from, to + 1));
        assert!(!super::replace_tail(&word, 0xbde9, from, to));
        assert!(super::replace_tail(&word, 0xbde8, from, to));
        assert!(!super::replace_tail(&word, 0xbde8, from, to));
        assert_eq!(word.into_inner(), 0xeb0f_52ab);
    }
    #[test]
    fn wide_call_owns_only_the_expected_displacement() {
        if !std::is_x86_feature_detected!("cmpxchg16b") {
            return;
        }
        let from = 0x456789abu32;
        let mut bytes = [0x55; 16];
        bytes[5] = 0xe8;
        bytes[6..10].copy_from_slice(&from.to_le_bytes());
        let mut data = u128::from_le_bytes(bytes);
        unsafe {
            assert!(!super::replace_wide(&mut data, 6, 0, 1));
            assert!(!super::replace_wide(&mut data, 13, from, 1));
            assert_eq!(data.to_le_bytes(), bytes);
            assert!(super::replace_wide(&mut data, 6, from, 1));
        }
        bytes[6..10].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(data.to_le_bytes(), bytes);
    }
}
