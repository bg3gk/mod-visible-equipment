//! Native file and event boundaries for the active GateKit profile.
use gatekit_sdk::{Event, WORLD_ENTER, WORLD_LEAVE};
use std::{
    fs::{self, File},
    io::{self, Read},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};
use windows_sys::Win32::{Storage::FileSystem::*, System::SystemInformation::GetTickCount64};

pub(crate) unsafe extern "C" fn resources(event: *const Event) {
    if let Some(event) = unsafe { super::plugin::event(event) }
        && event.kind == gatekit_sdk::RESOURCES_CHANGED
        && event.generation != 0
    {
        let _ = std::panic::catch_unwind(|| crate::host::resources(Some(&event)));
    }
}
pub(crate) unsafe extern "C" fn world(event: *const Event) {
    if crate::host::active()
        && let Some(event) = unsafe { super::plugin::event(event) }
    {
        let _ = std::panic::catch_unwind(|| observe(&event));
    }
}
fn observe(event: &Event) {
    let generation = event.generation;
    #[cfg(feature = "fx-trace")]
    if event.kind == gatekit_sdk::RESEARCH {
        crate::settings::research(generation, event.value);
        return;
    }
    if event.kind == gatekit_sdk::BEFORE_SAVE {
        crate::settings::config().before_save(generation, event.value);
        return;
    }
    if event.kind == gatekit_sdk::AFTER_SAVE {
        crate::settings::config().after_save(generation, event.value);
        return;
    }
    if event.kind == WORLD_LEAVE {
        crate::settings::config().world_leave(generation);
        #[cfg(feature = "fx-trace")]
        crate::log(format!("Campaign leave generation={generation}"));
        return;
    }
    if event.kind != WORLD_ENTER {
        return;
    }
    let campaign = crate::host::campaign(event.value)
        .and_then(|data| String::from_utf8(data).ok())
        .filter(|id| crate::settings::uuid(id));
    let verified = campaign.is_some();
    let mut config = crate::settings::config();
    if config.world_enter(generation, campaign) {
        config.load_save(event.value == 1);
        crate::log(format!(
            "Campaign enter generation={generation} role={} verified={verified}",
            event.value
        ));
    }
}

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid profile file")
}
pub fn ticks() -> u64 {
    unsafe { GetTickCount64() }
}
/// Use the same time base as a GateKit capture's source_qpc_100ns.
#[cfg(feature = "fx-trace")]
pub(crate) fn counter_time() -> Option<u64> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryPerformanceCounter(value: *mut i64) -> i32;
        fn QueryPerformanceFrequency(value: *mut i64) -> i32;
    }
    let (mut ticks, mut frequency) = (0, 0);
    // Both calls initialize a single caller-owned LARGE_INTEGER on success.
    if unsafe { QueryPerformanceCounter(&mut ticks) } == 0
        || unsafe { QueryPerformanceFrequency(&mut frequency) } == 0
        || ticks <= 0
        || frequency <= 0
    {
        return None;
    }
    u64::try_from(i128::from(ticks) * 10_000_000 / i128::from(frequency)).ok()
}
pub fn directory(path: &Path) -> bool {
    path.is_absolute()
        && path
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}
/// Keep the profile pinned across rotation. Never retain a writable log
/// handle between messages, so a reader can take a copy of the live trace.
pub(crate) struct Journal {
    home: PathBuf,
    _directory: File,
}

impl Journal {
    pub fn open(home: &Path) -> io::Result<Self> {
        let directory = pin(home)?;
        Ok(Self {
            home: fs::canonicalize(home)?,
            _directory: directory,
        })
    }

    pub fn sharing_violation(error: &io::Error) -> bool {
        error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32)
    }

    pub fn append(&self) -> io::Result<File> {
        let file = File::options()
            .read(true)
            .append(true)
            .create(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.home.join("client.log"))?;
        checked(&file)?;
        Ok(file)
    }

    pub fn rotate(&self) -> io::Result<()> {
        let current = match File::options()
            .read(true)
            .access_mode(FILE_GENERIC_READ | DELETE)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.home.join("client.log"))
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        checked(&current)?;
        if current.metadata()?.len() == 0 {
            return Ok(());
        }
        let prior = self.home.join("previous.log");
        match File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&prior)
        {
            Ok(file) => checked(&file)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }

        // Rename the validated source by handle. The UTF-16 destination is
        // in the same pinned folder. Windows replaces the directory entry
        // without opening its target for writing.
        let name: Vec<_> = prior.as_os_str().encode_wide().collect();
        let bytes = size_of_val(name.as_slice());
        let offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
        // Leave a terminating WCHAR even when the name ends exactly at
        // the word boundary. The Win32 wrapper reads a terminated path.
        let size = offset + bytes + size_of::<u16>();
        let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
        let ptr = buffer.as_mut_ptr().cast::<u8>();
        // The word buffer aligns the ABI header and includes its flexible
        // name field. FileNameLength is in bytes and excludes a terminator.
        if unsafe {
            let info = ptr.cast::<FILE_RENAME_INFO>();
            (*info).Anonymous.ReplaceIfExists = true;
            (*info).FileNameLength = bytes as u32;
            std::ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), ptr.add(offset), bytes);
            SetFileInformationByHandle(
                current.as_raw_handle(),
                FileRenameInfo,
                ptr.cast(),
                size as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn blocking_reader(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
}
fn checked(file: &File) -> io::Result<()> {
    check_handle(file, Source::Personal)
}
fn check_handle(file: &File, source: Source) -> io::Result<()> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if (source == Source::Personal && info.nNumberOfLinks != 1)
        || info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return Err(bad());
    }
    Ok(())
}

fn pin(home: &Path) -> io::Result<File> {
    if !home.is_absolute() {
        return Err(bad());
    }
    let directory = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(home)?;
    if directory.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || !directory.metadata()?.is_dir()
    {
        return Err(bad());
    }

    Ok(directory)
}

/// GateKit can share immutable package resources between profiles.
/// Personal input must have exactly one link.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Source {
    Package,
    Personal,
}

pub(crate) fn text(path: &Path, source: Source) -> io::Result<String> {
    const LIMIT: u64 = 1024 * 1024;
    let _directory = pin(path.parent().ok_or_else(bad)?)?;
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    check_handle(&file, source)?;
    if file.metadata()?.len() > LIMIT {
        return Err(bad());
    }
    let mut data = String::new();
    file.take(LIMIT + 1).read_to_string(&mut data)?;
    if data.len() as u64 > LIMIT {
        return Err(bad());
    }
    Ok(data)
}
