//! Developer qualification for a verified game window.
#[path = "test-keys/visible_equipment.rs"]
mod visible_equipment;

use gatekit_game::Target;

use std::{
    env, io,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::*,
    System::Threading::WaitForSingleObject,
};

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [profile, pid, key, flag, session] = args.as_slice() else {
        return Err(io::Error::other(
            "Expected VIEW GAME_PID KEY --inactive SESSION",
        ));
    };
    if flag != "--inactive" {
        return Err(io::Error::other("Expected an inactive session"));
    }
    let pid = pid.parse().map_err(io::Error::other)?;
    let target = Target::open(pid, Path::new(profile))?;
    target.on_inactive_desktop(session, || {
        visible_equipment::verify(&target, Path::new(profile), session, key)
    })
}

struct Notification(HANDLE);
impl Notification {
    fn watch(dir: &Path, tree: bool) -> io::Result<Self> {
        let name: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        let mask = FILE_NOTIFY_CHANGE_FILE_NAME
            | FILE_NOTIFY_CHANGE_DIR_NAME
            | FILE_NOTIFY_CHANGE_LAST_WRITE
            | FILE_NOTIFY_CHANGE_SIZE;
        let handle = unsafe { FindFirstChangeNotificationW(name.as_ptr(), i32::from(tree), mask) };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }

    fn wait(&self, deadline: Instant) -> io::Result<()> {
        let ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        if ms == 0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Expected game file update did not arrive",
            ));
        }
        // Sharing can be released just after the last write notification.
        match unsafe { WaitForSingleObject(self.0, ms.min(1000)) } {
            WAIT_OBJECT_0 if unsafe { FindNextChangeNotification(self.0) } != 0 => Ok(()),
            WAIT_TIMEOUT => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

impl Drop for Notification {
    fn drop(&mut self) {
        unsafe { FindCloseChangeNotification(self.0) };
    }
}

fn send(target: &Target, pid: u32, key: &str) -> io::Result<()> {
    // Win32 virtual key, set-1 scan code, extended flag for the navigation cluster.
    let (vk, scan, extended): (usize, u32, bool) = match key {
        "i" => (0x49, 0x17, false),
        "shift-f11" => (0x7a, 0x57, false),
        _ => return Err(io::Error::other("Unknown test navigation key")),
    };
    // Window handles are borrowed. The verified process handle in Target
    // stays open; check the window again before each posted transition.
    unsafe {
        let mut window = GetTopWindow(ptr::null_mut());
        while !window.is_null() {
            let mut owner = 0;
            GetWindowThreadProcessId(window, &mut owner);
            if owner == pid {
                if gatekit_game::session_window::renderer(pid)? == window {
                    let bits = 1 | (scan << 16) | (u32::from(extended) << 24);
                    let mut events =
                        vec![(WM_KEYDOWN, vk, bits), (WM_KEYUP, vk, bits | 0xc0000000)];
                    if key == "shift-f11" {
                        let shift = 1 | (0x2a << 16);
                        events.insert(0, (WM_KEYDOWN, 0x10, shift));
                        events.push((WM_KEYUP, 0x10, shift | 0xc0000000));
                    }
                    for (message, vk, flags) in events {
                        target.check_window(window)?;
                        if PostMessageW(window, message, vk, flags as isize) == 0 {
                            return Err(io::Error::last_os_error());
                        }
                        if message == WM_KEYDOWN && key != "shift-f11" {
                            thread::sleep(Duration::from_millis(90));
                        }
                    }
                    println!(
                        "Posted test key {key} to BG3 PID {pid}. Game consumption requires independent observation."
                    );
                    return Ok(());
                }
            }
            window = GetWindow(window, GW_HWNDNEXT);
        }
    }
    Err(io::Error::other("No matching window for verified renderer"))
}
