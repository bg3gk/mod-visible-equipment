//! The DX11 recorder holds its own packet stream. Publish an extra zero-count
//! draw **only** for triangles cut by the surface. Consume its interpolated
//! vertices with the same material and restore the native input before returning.
use super::profile::{DX_DISPATCH as DISPATCH, DX_PREPARE as PREPARE};
use super::{DrawPart, at, field, fragments::Fragments};
use crate::engine::hooks::{DRAW, Point};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicPtr, Ordering},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use windows::Win32::Graphics::{
    Direct3D11::*,
    Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_R16_UINT, DXGI_FORMAT_R32_UINT},
};
use windows::core::Interface;
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, RtlCaptureContext};
struct Packet {
    created: Instant,
    index: usize,
    format: DXGI_FORMAT,
    streams: [usize; 2],
    data: Arc<Fragments>,
}
static PENDING: LazyLock<Mutex<HashMap<usize, Packet>>> = LazyLock::new(Default::default);
pub(super) fn point() -> Option<Point> {
    static TARGET: Target = Target {
        capture: RtlCaptureContext,
        submit: prepared,
    };
    Some(Point::call(
        "renderer.dx11.prepare",
        DISPATCH,
        PREPARE,
        bind(&TARGET)?,
    ))
}
pub fn reset() {
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).clear();
}
pub fn send(buffer: usize, part: &DrawPart, data: Arc<Fragments>) -> bool {
    if !DRAW.active() {
        return false;
    }
    // Recording may flush another packet. Never hold the table across an
    // engine call. Missing the insertion lock must not expose a full face.
    let Some(p) = super::dx_send(buffer, 0, 0, false) else {
        return false;
    };
    let mut packets = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if packets.len() >= 128 {
        packets.retain(|_, p| p.created.elapsed() < Duration::from_millis(150));
        if packets.len() >= 128 {
            return false;
        }
    }
    packets.insert(
        p,
        Packet {
            created: Instant::now(),
            index: part.index,
            format: if part.width == 2 {
                DXGI_FORMAT_R16_UINT
            } else {
                DXGI_FORMAT_R32_UINT
            },
            streams: [part.vertex, part.position],
            data,
        },
    );
    true
}
// One immutable pair for the pinned client. The separately compiled Rust
// entry uses opaque, 16-byte aligned Windows CONTEXT storage.
#[repr(C)]
struct Target {
    capture: unsafe extern "system" fn(*mut CONTEXT),
    submit: unsafe extern "system" fn(usize, *const CONTEXT),
}

#[link(name = "ve_packet.obj", kind = "static", modifiers = "+verbatim")]
unsafe extern "system" {
    fn ve_packet(state: usize);
    static VE_PACKET_TARGET: AtomicPtr<()>;
}

// The DX11 recorder omits the crossing faces once it commits the packet.
// Verify the linked frame *before* registering any draw. Its only path
// saves RSI, RDI and RBX, allocates 1264 bytes, loads this exact target
// and calls RtlCaptureContext without touching R13. The single REL32
// refers to our binding. Normalize it only after checking its destination.
fn verified_frame(start: usize, slot: usize, mut code: [u8; 51], unwind: [u8; 16]) -> bool {
    let offset = i32::from_le_bytes(code[16..20].try_into().unwrap());
    if start
        .checked_add(20)
        .and_then(|end| end.checked_add_signed(offset as isize))
        != Some(slot)
    {
        return false;
    }
    code[16..20].fill(0);
    let digest = Sha256::new()
        .chain_update(code)
        .chain_update(unwind)
        .finalize();
    format!("{digest:x}") == "24b3ac8dfe3cfa6b438c20f66eed4717b2837d8f8c2d65e7f48af608c66e0c36"
}

fn bind(target: &'static Target) -> Option<usize> {
    let address = ve_packet as *const () as usize;
    let slot = unsafe { &VE_PACKET_TARGET };
    let (code, unwind) = super::caller::linked_frame(address)?;
    if !verified_frame(address, std::ptr::from_ref(slot) as usize, code, unwind) {
        return None;
    }
    let pointer = std::ptr::from_ref(target).cast_mut().cast();
    match slot.compare_exchange(
        std::ptr::null_mut(),
        pointer,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => Some(address),
        Err(current) => (current == pointer).then_some(address),
    }
}

// At the verified DX11 dispatch site R13 holds the 16-byte DrawIndexed
// command. Only project this initialized field of the Windows capture.
unsafe extern "system" fn prepared(state: usize, capture: *const CONTEXT) {
    let packet = unsafe { (*capture).R13 as usize };
    let native: unsafe extern "system" fn(usize) = unsafe { std::mem::transmute(at(PREPARE)) };
    unsafe { native(state) };
    if !DRAW.active() {
        return;
    }
    crate::geometry::dx_dispatch(state);
    if packet == 0 || unsafe { (packet as *const [u32; 4]).read_unaligned() } != [0x28, 0, 0, 0] {
        return;
    }
    let Some(entry) = PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&packet)
    else {
        return;
    };
    if entry.created.elapsed() > Duration::from_millis(200) {
        return;
    }
    if unsafe { emit(state, &entry) } {
        super::CUT_HITS.fetch_add(1, super::Relaxed);
    }
}

unsafe fn emit(state: usize, packet: &Packet) -> bool {
    unsafe {
        let raw = field::<usize>(state, 0x48) as *mut _;
        let Some(ctx) = ID3D11DeviceContext::from_raw_borrowed(&raw) else {
            return false;
        };
        let split = packet.data.uv_offset != 0;
        let n = if split { 2 } else { 1 };
        let mut current = [None, None];
        let mut index = None;
        let (mut strides, mut offsets, mut index_offset) = ([0; 2], [0; 2], 0);
        ctx.IAGetVertexBuffers(
            0,
            n,
            Some(current.as_mut_ptr()),
            Some(strides.as_mut_ptr()),
            Some(offsets.as_mut_ptr()),
        );
        let mut format = DXGI_FORMAT::default();
        ctx.IAGetIndexBuffer(Some(&mut index), Some(&mut format), Some(&mut index_offset));
        let streams = current
            .each_ref()
            .map(|b| b.as_ref().map_or(0, |v| v.as_raw() as usize));
        let expected = if split {
            [4, packet.data.stride]
        } else {
            [packet.data.stride, 0]
        };
        if index.as_ref().map_or(0, |v| v.as_raw() as usize) != packet.index
            || format != packet.format
            || index_offset != 0
        {
            return false;
        }
        // If an upload failed or the shader used a different layout, restore
        // the original crossing faces on this exact object and index buffer.
        let fallback = || {
            for &first in &packet.data.original {
                ctx.DrawIndexed(3, first, 0);
            }
            false
        };
        if streams != packet.streams || strides != expected || offsets != [0; 2] {
            return fallback();
        }
        let Some(vertex) = packet
            .data
            .dx11
            .get_or_init(|| {
                let device = ctx.GetDevice().ok()?;
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: packet.data.bytes.len() as u32,
                    Usage: D3D11_USAGE_IMMUTABLE,
                    BindFlags: D3D11_BIND_VERTEX_BUFFER.0 as u32,
                    ..Default::default()
                };
                let data = D3D11_SUBRESOURCE_DATA {
                    pSysMem: packet.data.bytes.as_ptr().cast(),
                    ..Default::default()
                };
                let mut generated = None;
                device
                    .CreateBuffer(&desc, Some(&data), Some(&mut generated))
                    .ok()?;
                generated
            })
            .as_ref()
        else {
            return fallback();
        };
        let generated = [Some(vertex.clone()), split.then(|| vertex.clone())];
        let uv = [packet.data.uv_offset, 0];
        ctx.IASetVertexBuffers(
            0,
            n,
            Some(generated.as_ptr()),
            Some(strides.as_ptr()),
            Some(uv.as_ptr()),
        );
        ctx.Draw(packet.data.count(), 0);
        ctx.IASetVertexBuffers(
            0,
            n,
            Some(current.as_ptr()),
            Some(strides.as_ptr()),
            Some(offsets.as_ptr()),
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::caller::{Capture, linked_frame};
    use super::*;
    use std::{hint::black_box, sync::Barrier, thread};

    static TEST: Target = Target {
        capture: RtlCaptureContext,
        submit: receive,
    };
    unsafe extern "system" fn receive(state: usize, input: *const CONTEXT) {
        unsafe { (*(state as *mut CONTEXT)).R13 = (*input).R13 };
    }

    #[test]
    fn registration_rejects_any_other_frame_or_relocation() {
        let start = ve_packet as *const () as usize;
        let slot = &raw const VE_PACKET_TARGET as usize;
        let (code, unwind) = linked_frame(start).unwrap();
        assert!(verified_frame(start, slot, code, unwind));
        assert!(!verified_frame(start, slot + 1, code, unwind));
        assert!(!verified_frame(usize::MAX, slot, code, unwind));
        for n in 0..code.len() {
            let mut other = code;
            other[n] ^= 1;
            assert!(!verified_frame(start, slot, other, unwind));
        }
        for n in 0..unwind.len() {
            let mut other = unwind;
            other[n] ^= 1;
            assert!(!verified_frame(start, slot, code, other));
        }
    }

    type Sample = unsafe extern "system" fn(*mut CONTEXT);
    #[derive(Default)]
    struct Pair {
        step: usize,
        direct: u64,
    }
    impl Pair {
        // One caller, one call site, no loop state in the measured frame.
        #[inline(never)]
        fn next(&mut self, context: &mut CONTEXT, entry: Sample) -> Option<Sample> {
            self.step += 1;
            match self.step {
                1 => Some(RtlCaptureContext),
                2 => {
                    self.direct = context.R13;
                    context.R13 = !self.direct;
                    Some(entry)
                }
                _ => {
                    assert_eq!(self.direct, context.R13);
                    None
                }
            }
        }
    }

    #[test]
    fn linked_packet_entry_reads_the_original_r13_on_both_threads() {
        let ready = Barrier::new(2);
        let run = || {
            let address = bind(&TEST).unwrap();
            // The Win64 state argument here is our own output pointer.
            let entry: Sample = unsafe { std::mem::transmute(address) };
            let mut state = Capture::default();
            let mut pair = Pair::default();
            ready.wait();
            while let Some(callback) = pair.next(&mut state.0, entry) {
                unsafe { callback(&raw mut state.0) };
            }
            state.0.Rsp
        };
        thread::scope(|scope| {
            let other = scope.spawn(run);
            assert_ne!(run(), other.join().unwrap());
        });
        assert!(point().is_none(), "a live target must never be replaced");
    }

    #[test]
    #[ignore = "release cost of one linked DX11 packet capture without native submission"]
    fn packet_capture_cost() {
        let address = bind(&TEST).unwrap();
        let entry: unsafe extern "system" fn(usize) = unsafe { std::mem::transmute(address) };
        let mut state = Capture::default();
        let mut times = [0.; 101];
        for t in &mut times {
            let started = Instant::now();
            for _ in 0..8192 {
                unsafe { entry(black_box(&raw mut state.0 as usize)) };
            }
            *t = started.elapsed().as_nanos() as f64 / 8192.;
        }
        black_box(state);
        times.sort_by(f64::total_cmp);
        println!(
            "101 batch means at 8192 DX11 packet calls each, ns/call p50={:.2} p95={:.2} p99={:.2}",
            times[50], times[95], times[99]
        );
    }
}
