//! Observe buttons on the controllers opened by the game. No SDL event handler or
//! controller handle survives a sample.
use crate::ui::slots::gamepad::{ACCEPT, DOWN, Device, Sample, UP, assign};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

pub(super) fn sample(split: bool) -> Sample {
    unsafe { read(split) }.unwrap_or_default()
}

unsafe fn read(split: bool) -> Option<Sample> {
    // SAFETY: Only SDL2 functions with the published signatures are called.
    // The game owns SDL's module for the duration of the inventory callback.
    unsafe {
        let module = GetModuleHandleW(windows_sys::w!("SDL2.dll"));
        if module.is_null() {
            return None;
        }
        macro_rules! symbol {
            ($name:literal, $ty:ty) => {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(GetProcAddress(
                    module,
                    $name.as_ptr().cast(),
                )?)
            };
        }
        let count = symbol!(c"SDL_NumJoysticks", unsafe extern "C" fn() -> i32);
        let instance = symbol!(
            c"SDL_JoystickGetDeviceInstanceID",
            unsafe extern "C" fn(i32) -> i32
        );
        let opened = symbol!(
            c"SDL_GameControllerFromInstanceID",
            unsafe extern "C" fn(i32) -> usize
        );
        // Older SDL builds lack a per-device player index. With those builds
        // the fallback is the enumeration order of controllers opened by BG3.
        let player = GetProcAddress(module, c"SDL_GameControllerGetPlayerIndex".as_ptr().cast())
            .map(|entry| {
                std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    unsafe extern "C" fn(usize) -> i32,
                >(entry)
            });
        let button = symbol!(
            c"SDL_GameControllerGetButton",
            unsafe extern "C" fn(usize, i32) -> u8
        );
        let lock = symbol!(c"SDL_LockJoysticks", unsafe extern "C" fn());
        let unlock = symbol!(c"SDL_UnlockJoysticks", unsafe extern "C" fn());
        let mut devices = [Device::default(); 2];
        let mut used = 0;
        lock();
        let total = count();
        for i in 0..total.min(32) {
            let id = instance(i);
            let controller = opened(id);
            if controller == 0 {
                continue;
            }
            if used == devices.len() {
                used += 1;
                break;
            }
            devices[used] = Device {
                instance: id,
                player: player.map_or(-1, |get| get(controller)),
                buttons: (button(controller, 0) * ACCEPT)
                    | (button(controller, 11) * UP)
                    | (button(controller, 12) * DOWN),
            };
            used += 1;
        }
        unlock();
        if total > 32 {
            return None;
        }
        assign(devices.get(..used)?, split)
    }
}
