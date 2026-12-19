//! Windows entry point and process-lifetime lease for the native VE provider.
use gatekit_sdk::{Api, Client, Event, READY, SHUTDOWN};
use sha2::{Digest, Sha256};
use std::{fs, io, ptr};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
};

// Only one module in this process may own the equipment callbacks.
struct Instance(HANDLE);
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}
impl Instance {
    fn acquire() -> io::Result<Self> {
        let key: Vec<_> = format!("Local\\VisibleEquipment.{}\0", std::process::id())
            .encode_utf16()
            .collect();
        let handle = unsafe { CreateMutexW(ptr::null(), 0, key.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let lease = Self(handle);
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Err(io::Error::other("Visible Equipment already loaded"));
        }
        Ok(lease)
    }
}

/// Verify the executable before registering any engine callbacks. The lease
/// drops on every failure and stays with the pinned DLL after a successful boot.
pub(crate) fn initialize(host: Client) -> io::Result<()> {
    let lease = Instance::acquire()?;
    let exe = std::env::current_exe()?;
    if !exe.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        ["bg3.exe", "bg3_dx11.exe"]
            .iter()
            .any(|v| n.eq_ignore_ascii_case(v))
    }) {
        return Err(io::Error::other("Expected a verified BG3 process"));
    }
    let mut digest = Sha256::new();
    io::copy(&mut fs::File::open(exe)?, &mut digest)?;
    let digest = format!("{:x}", digest.finalize());
    // GateKit chooses the session. The client separately checks its own
    // build-specific engine structures before registering any callbacks.
    if !super::abi::setup(unsafe { GetModuleHandleW(ptr::null()) } as usize, &digest) {
        return Err(io::Error::other("Unsupported executable or engine layout"));
    }
    crate::host::activate(host, &digest)?;
    std::mem::forget(lease);
    Ok(())
}

/// # Safety
/// GateKit supplies a readable size field and at least that many bytes
/// for the duration of the callback. No borrowed event leaves this module.
pub(super) unsafe fn event(input: *const Event) -> Option<Event> {
    if input.is_null() || unsafe { input.cast::<u32>().read() } < size_of::<Event>() as u32 {
        return None;
    }
    let event = unsafe { &*input };
    Some(Event {
        size: event.size,
        kind: event.kind,
        generation: event.generation,
        value: event.value,
    })
}

pub(crate) unsafe extern "C" fn ready(input: *const Event) {
    if let Some(event) = unsafe { event(input) }
        && event.kind == READY
    {
        let _ = std::panic::catch_unwind(crate::host::ready);
    }
}
pub(crate) unsafe extern "C" fn shutdown(input: *const Event) {
    if let Some(event) = unsafe { event(input) }
        && event.kind == SHUTDOWN
    {
        let _ = std::panic::catch_unwind(crate::host::shutdown);
    }
}

pub(crate) fn finish() {
    let _ = std::panic::catch_unwind(super::render::shutdown);
    let _ = std::panic::catch_unwind(super::hooks::shutdown);
    #[cfg(feature = "fx-trace")]
    let _ = std::panic::catch_unwind(super::render::geometry::report_shutdown);
    let _ = std::panic::catch_unwind(crate::profile::shutdown);
}

/// # Safety
/// GateKit must pass its immutable process-lifetime ABI table on the client thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GateKitPluginInit(api: *const Api) -> i32 {
    let Some(host) = (unsafe { Client::new(api) }) else {
        return 1;
    };
    match std::panic::catch_unwind(|| crate::host::boot(host)) {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => {
            host.log(&format!("Visible Equipment initialization failed: {e}"));
            1
        }
        Err(_) => {
            host.log("Visible Equipment initialization panicked");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_events_never_read_beyond_the_published_prefix() {
        let prefix = size_of::<u32>() as u32;
        let complete = Event {
            size: size_of::<Event>() as u32,
            kind: READY,
            generation: 17,
            value: 2,
        };
        assert!(unsafe { event(ptr::null()) }.is_none());
        assert!(unsafe { event(ptr::from_ref(&prefix).cast()) }.is_none());
        let copied = unsafe { event(&complete) }.unwrap();
        assert_eq!(
            (copied.kind, copied.generation, copied.value),
            (READY, 17, 2)
        );
    }
    #[test]
    fn refuses_missing_host_and_duplicate_instances() {
        assert_ne!(unsafe { GateKitPluginInit(ptr::null()) }, 0);
        let first = Instance::acquire().unwrap();
        assert!(Instance::acquire().is_err());
        drop(first);
        assert!(Instance::acquire().is_ok());
    }
}
