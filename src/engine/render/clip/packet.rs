//! Single Windows x64 DX11 packet entry. Keep the capture unconditional.
//! The client checks this linked frame before registering any draws.
#![no_std]

use core::{
    mem::MaybeUninit,
    sync::atomic::{AtomicPtr, Ordering},
};

// Opaque storage for a Windows x64 CONTEXT. Only the client reads R13.
#[repr(C, align(16))]
struct Capture([u8; 1232]);

#[repr(C)]
struct Target {
    capture: unsafe extern "system" fn(*mut Capture),
    submit: unsafe extern "system" fn(usize, *const Capture),
}

#[unsafe(no_mangle)]
pub static VE_PACKET_TARGET: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());

/// # Safety
/// Publish the entry only after binding the permanent target to Windows
/// RtlCaptureContext and a synchronous consumer of its populated fields.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ve_packet(state: usize) {
    let target = unsafe { &*VE_PACKET_TARGET.load(Ordering::Acquire).cast::<Target>() };
    let mut capture = MaybeUninit::<Capture>::uninit();
    unsafe { (target.capture)(capture.as_mut_ptr()) };
    unsafe { (target.submit)(state, capture.as_ptr()) };
}
