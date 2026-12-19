//! Recover the caller of one Windows x64 draw callback. The renderer passes
//! only a model, command buffer and optional instance count. Its nonvolatile
//! registers and stack identify the drawable and the current render pass.
use super::{at, profile::Profile};
use std::{ptr, sync::OnceLock};
use windows_sys::Win32::System::{
    Diagnostics::Debug::{
        CONTEXT, IMAGE_RUNTIME_FUNCTION_ENTRY, RtlLookupFunctionEntry, RtlVirtualUnwind,
        UNW_FLAG_NHANDLER,
    },
    Threading::GetCurrentThreadStackLimits,
};

// The Windows ABI requires 16-byte alignment even when the Rust binding
// represents vector registers as pairs of integers.
#[repr(C, align(16))]
#[derive(Default)]
pub(super) struct Capture(pub(super) CONTEXT);
const _: () = assert!(size_of::<Capture>() == 1232);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Entry {
    image: u64,
    metadata: usize,
    begin: u64,
    end: u64,
}

impl Entry {
    fn lookup(address: usize) -> Option<Self> {
        let mut image = 0;
        // Our callback code and its unwind metadata stay in the pinned DLL.
        let metadata =
            unsafe { RtlLookupFunctionEntry(address as u64, &mut image, ptr::null_mut()) };
        let record = unsafe { metadata.as_ref() }?;
        let entry = Self {
            image,
            metadata: metadata as usize,
            begin: image.checked_add(record.BeginAddress as u64)?,
            end: image.checked_add(record.EndAddress as u64)?,
        };
        (entry.begin..entry.end)
            .contains(&(address as u64))
            .then_some(entry)
    }

    /// The capture must have been taken in this entry, on the current
    /// thread, and the entry's frame must remain live through the call.
    unsafe fn unwind(self, captured: &mut Capture) -> Option<Caller> {
        let c = &mut captured.0;
        if !(self.begin..self.end).contains(&c.Rip) {
            return None;
        }
        let (mut low, mut high) = (0, 0);
        unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
        let start = c.Rsp as usize;
        if !(low..high).contains(&start) || !start.is_multiple_of(16) {
            return None;
        }
        let mut data = ptr::null_mut();
        let mut frame = 0;
        // Apply the unwind record to a local copy. No exception is raised,
        // no handler runs and the live instruction pointer never changes.
        unsafe {
            RtlVirtualUnwind(
                UNW_FLAG_NHANDLER,
                self.image,
                c.Rip,
                self.metadata as *const IMAGE_RUNTIME_FUNCTION_ENTRY,
                c,
                &mut data,
                &mut frame,
                ptr::null_mut(),
            );
        }
        let sp = c.Rsp as usize;
        (sp > start && sp < high && sp.is_multiple_of(16)).then_some(Caller {
            pc: c.Rip as usize,
            sp,
            high,
            bp: c.Rbp as usize,
            di: c.Rdi as usize,
            r12: c.R12 as usize,
        })
    }
}

static ENTRIES: OnceLock<[Entry; 2]> = OnceLock::new();

/// Read one complete linked function and its Windows unwind record from
/// the pinned client. Reject import thunks and interior addresses.
pub(super) fn linked_frame<const N: usize, const U: usize>(
    address: usize,
) -> Option<([u8; N], [u8; U])> {
    use crate::engine::memory::try_field;
    let entry = Entry::lookup(address)?;
    if entry.begin as usize != address || entry.end.checked_sub(entry.begin)? != N as u64 {
        return None;
    }
    let record = unsafe { &*(entry.metadata as *const IMAGE_RUNTIME_FUNCTION_ENTRY) };
    let offset = unsafe { record.Anonymous.UnwindData };
    Some(unsafe {
        (
            try_field(address, 0)?,
            try_field(entry.image as usize, offset as usize)?,
        )
    })
}

pub(super) fn prepare(direct: usize, batch: usize) -> bool {
    let (Some(a), Some(b)) = (Entry::lookup(direct), Entry::lookup(batch)) else {
        return false;
    };
    let entries = [a, b];
    ENTRIES.get_or_init(|| entries) == &entries
}

struct Caller {
    pc: usize,
    sp: usize,
    high: usize,
    bp: usize,
    di: usize,
    r12: usize,
}

impl Caller {
    /// The verified renderer callback keeps these caller locals live.
    unsafe fn arguments(
        &self,
        profile: &Profile,
        batch: bool,
        resolve: impl Fn(u32) -> usize,
    ) -> Option<(usize, usize)> {
        let sites = if batch {
            profile.instance_sites
        } else {
            std::slice::from_ref(&profile.site)
        };
        if !sites.iter().any(|&rva| {
            let site = resolve(rva);
            site != 0 && site.checked_add(5) == Some(self.pc)
        }) {
            return None;
        }
        // The unwound SP is the caller's SP before CALL. The return address
        // occupied eight bytes at entry, so entry + 0x50 is caller + 0x48.
        let (object, slot) = if profile.indexed == 0 {
            (self.di, self.sp.checked_add(0x48)?)
        } else {
            (self.r12, self.bp.checked_sub(0x68)?)
        };
        if object == 0
            || slot < self.sp
            || slot.checked_add(size_of::<usize>())? > self.high
            || !slot.is_multiple_of(align_of::<usize>())
        {
            return None;
        }
        let context = unsafe { (slot as *const usize).read() };
        (context != 0).then_some((object, context))
    }
}

/// Call only from the verified draw entry immediately after capturing it.
pub(super) unsafe fn arguments(
    capture: &mut Capture,
    profile: &Profile,
    batch: bool,
) -> Option<(usize, usize)> {
    let entry = ENTRIES.get()?[usize::from(batch)];
    unsafe { entry.unwind(capture)?.arguments(profile, batch, at) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::builds::draw::{DX11, VK};
    use std::{hint::black_box, sync::Barrier, thread, time::Instant};
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureContext;

    #[test]
    fn all_draw_entries_have_unwind_metadata() {
        for address in [
            super::super::direct::<false> as *const () as usize,
            super::super::direct::<true> as *const () as usize,
            super::super::batch::<false> as *const () as usize,
            super::super::batch::<true> as *const () as usize,
        ] {
            assert!(Entry::lookup(address).is_some());
        }
    }

    #[test]
    fn only_the_matching_call_site_can_supply_a_stack_argument() {
        let mut slots = [0usize; 16];
        slots[9] = 0x1234;
        slots[10] = 0x5678;
        let sp = slots.as_ptr() as usize;
        let resolve = |rva: u32| 0x140000000 + rva as usize;
        for profile in [&DX11, &VK] {
            for (site, batch) in std::iter::once((profile.site, false))
                .chain(profile.instance_sites.iter().map(|&site| (site, true)))
            {
                let mut frame = Caller {
                    pc: resolve(site) + 5,
                    sp,
                    high: sp + size_of_val(&slots),
                    bp: sp + 80 + 0x68,
                    di: 3,
                    r12: 7,
                };
                let read = |f: &Caller, mode| unsafe { f.arguments(profile, mode, resolve) };
                let expected = if profile.indexed == 0 {
                    (3, 0x1234)
                } else {
                    (7, 0x5678)
                };
                assert_eq!(read(&frame, batch), Some(expected));
                assert_eq!(read(&frame, !batch), None);
                frame.pc -= 1;
                assert_eq!(read(&frame, batch), None);
                frame.pc += 1;
                frame.high = sp + 72;
                assert_eq!(read(&frame, batch), None);
                frame.high = sp + size_of_val(&slots);
                frame.bp = 0;
                frame.di = 0;
                assert_eq!(read(&frame, batch), None);
            }
        }
        black_box(slots);
    }

    // The direct control and the callback share a call site. Keep the
    // loop state in advance so it cannot change the caller's registers.
    type Sample = unsafe extern "system" fn(*mut CONTEXT);
    #[inline(never)]
    unsafe extern "system" fn sample(out: *mut CONTEXT) {
        unsafe { RtlCaptureContext(out) };
        let record = unsafe { &mut *out.cast::<Capture>() };
        let Some(entry) = Entry::lookup(sample as *const () as usize) else {
            record.0.Rip = 0;
            return;
        };
        if unsafe { entry.unwind(record) }.is_none() {
            record.0.Rip = 0;
        }
    }

    #[derive(Default)]
    struct Control {
        step: usize,
        direct: [u64; 5],
    }
    impl Control {
        #[inline(never)]
        fn advance(&mut self, c: &CONTEXT) -> Option<Sample> {
            let frame = [c.Rip, c.Rsp, c.Rbp, c.Rdi, c.R12];
            self.step += 1;
            match self.step {
                1 => Some(RtlCaptureContext),
                2 => {
                    self.direct = frame;
                    Some(sample)
                }
                _ => {
                    assert_ne!(self.direct[0], 0);
                    assert_eq!(frame, self.direct);
                    None
                }
            }
        }
    }

    #[test]
    fn one_step_reconstructs_the_native_caller_on_each_thread() {
        let ready = Barrier::new(2);
        let compare = || {
            let mut control = Control::default();
            let mut out = Capture::default();
            ready.wait();
            while let Some(callback) = control.advance(&out.0) {
                unsafe { callback(&raw mut out.0) };
            }
            control.direct[1]
        };
        thread::scope(|scope| {
            let other = scope.spawn(compare);
            let here = compare();
            assert_ne!(here, other.join().unwrap());
        });
    }

    #[inline(never)]
    unsafe extern "system" fn measure(entry: &Entry) -> usize {
        let mut captured = Capture::default();
        unsafe { RtlCaptureContext(&raw mut captured.0) };
        unsafe { entry.unwind(&mut captured) }.map_or(0, |frame| frame.pc)
    }

    #[test]
    fn a_different_wrapper_cannot_supply_the_callers_frame() {
        let foreign = Entry::lookup(sample as *const () as usize).unwrap();
        assert_eq!(unsafe { measure(&foreign) }, 0);
    }

    #[test]
    #[ignore = "release cost of one Win64 caller capture, without a game or graphics device"]
    fn caller_recovery_cost() {
        let entry = Entry::lookup(measure as *const () as usize).unwrap();
        let mut times = [0.; 101];
        for t in &mut times {
            let started = Instant::now();
            for _ in 0..8192 {
                assert_ne!(unsafe { measure(black_box(&entry)) }, 0);
            }
            *t = started.elapsed().as_nanos() as f64 / 8192.;
        }
        times.sort_by(f64::total_cmp);
        println!(
            "101 batch means at 8192 calls each, ns/call p50={:.2} p95={:.2} p99={:.2}",
            times[50], times[95], times[99]
        );
    }
}
