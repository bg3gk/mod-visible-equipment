//! Decode the two CRT registration forms used by the supported clients.
//! The names are static, but the numeric IDs are assigned at startup. Keep
//! the addresses of their slots and resolve IDs only when the game is live.

use super::{
    INVALID_ID, Id,
    abi::Image,
    ecs::{FRAME, PERSISTENT},
    read,
};
use std::collections::HashMap;
use std::ops::Range;

pub(super) const DESIRED: &str = "ecl::equipment::VisualsDesiredStateComponent";
pub(super) const MASK: &str = "ecl::InvisibilityAttachmentComponent";
pub(super) const FADES: [&str; 2] = ["ls::FadingView0Component", "ls::FadingView1Component"];

struct Registration {
    slot: usize,
    event: bool,
}
type Names = HashMap<String, Registration>;

pub(super) struct Discovery {
    pub image: &'static Image,
    pub base: usize,
    pub code: Range<usize>,
    systems: Names,
    components: Names,
    pub thread_index: usize,
    pub create_mask: usize,
    pub create_fade: [usize; 2],
    pub remove_component: usize,
}

impl Discovery {
    pub fn lookup(&self, name: &str, system: bool) -> Id {
        let table = if system {
            &self.systems
        } else {
            &self.components
        };
        let Some(reg) = table.get(name) else {
            return INVALID_ID;
        };
        // The aligned slot belongs to the process image for the DLL lifetime.
        let id = unsafe { (reg.slot as *const u32).read_volatile() };
        let maximum = if system {
            4096
        } else if reg.event {
            FRAME
        } else {
            PERSISTENT
        };
        if id >= maximum {
            INVALID_ID
        } else {
            (id as Id) | if reg.event { 0x8000 } else { 0 }
        }
    }

    fn bytes(&self, rva: u32, len: usize) -> Option<&[u8]> {
        let pos = self.base.checked_add(rva as usize)?;
        if (rva as usize).checked_add(len)? > self.image.profile.image_size as usize
            || !read(pos, len)
        {
            return None;
        }
        // Only used while inspecting static instructions, PE headers and names.
        Some(unsafe { std::slice::from_raw_parts(pos as *const u8, len) })
    }

    fn relative(&self, op: u32) -> Option<u32> {
        relative(self.bytes(op, 4)?, 0, op, 0)
    }

    fn read_types(&mut self) -> Option<()> {
        const END: u32 = 0x570000;
        const START: u32 = 0x1000;
        let p = self.image.profile;
        let region = self.bytes(START, (END - START + 80) as usize)?;
        let mut components = Names::new();
        let mut systems = Names::new();
        for i in 0..(END - START) as usize {
            if region[i] != 0x48 || region[i + 2] != 5 {
                continue;
            }
            let op = &region[i..i + 80];
            let here = START + i as u32;
            let (context, id, name_op) = if op[1] == 0x8b
                && op[28..30] == [0xc7, 5]
                && op[37] == 0x7f
                && op[7..9] == [0x48, 0x89]
                && op[14..16] == [0x48, 0x8d]
            {
                (
                    relative(op, 3, here, 0),
                    relative(op, 30, here, 4),
                    Some(here + 70),
                )
            } else if op[1] == 0x8d
                && op[19] == 0xe8
                && op[24..30] == [0x0f, 0x10, 0, 0x48, 0x8b, 5]
            {
                (
                    relative(op, 30, here, 0),
                    relative(op, 3, here, 0),
                    relative(op, 20, here, 0).and_then(|n| n.checked_add(0x6e)),
                )
            } else {
                continue;
            };
            let (Some(context), Some(id), Some(name_op)) = (context, id, name_op) else {
                continue;
            };
            if ![p.systems, p.components, p.events].contains(&context)
                || id % 4 != 0
                || !(END..p.image_size - 4).contains(&id)
            {
                continue;
            }
            let Some(name_ref) = self.bytes(name_op, 7) else {
                continue;
            };
            if !name_ref.starts_with(&[0x48, 0x8d, 5]) {
                continue;
            }
            let Some(name) = relative(name_ref, 3, name_op, 0)
                .and_then(|offset| self.bytes(offset, 192))
                .and_then(native_name)
            else {
                continue;
            };
            let table = if context == p.systems {
                &mut systems
            } else {
                &mut components
            };
            let slot = self.base + id as usize;
            if !read(slot, 4)
                || table
                    .insert(
                        name.to_owned(),
                        Registration {
                            slot,
                            event: context == p.events,
                        },
                    )
                    .is_some()
            {
                return None;
            }
        }
        if systems.len() != 934
            || components.len() != 2647
            || !systems.contains_key("ecl::equipment::VisualsVisibilityStateSystem")
            || !components.contains_key("ecl::equipment::VisualsVisibilityStateComponent")
        {
            return None;
        }
        self.systems = systems;
        self.components = components;
        Some(())
    }

    fn named_slot(&self, name: &str, op: u32) -> bool {
        self.relative(op).is_some_and(|rva| {
            self.components
                .get(name)
                .is_some_and(|v| v.slot == self.base + rva as usize)
        })
    }

    fn code_at(&self, rva: u32) -> Option<usize> {
        let target = self.base + rva as usize;
        self.code.contains(&target).then_some(target)
    }

    fn read_requests(&mut self) -> Option<()> {
        // Independent add and remove sites verify the same TLS selector
        // and command stride. Only masks and fades need a constructor.
        let p = self.image.profile;
        let (add, drop) = (p.create_site, p.remove_site);
        if self.bytes(add, 1)? != [0xe8]
            || self.bytes(drop, 1)? != [0xe8]
            || self.bytes(add + 15, 12)? != b"\x48\xc1\xe1\x06\x48\x03\x8e\x70\x01\x00\x00\xe8"
            || self.bytes(drop + 25, 12)? != b"\x48\xc1\xe1\x06\x48\x03\x8f\x70\x01\x00\x00\xe8"
        {
            return None;
        }
        let selector = self.relative(add + 1)?;
        let remove = self.relative(drop + 37)?;
        let index = self.code_at(selector)?;
        let delete = self.code_at(remove)?;
        if self.relative(drop + 1)? != selector || !self.named_slot(DESIRED, drop + 8) {
            return None;
        }
        self.thread_index = index;
        self.remove_component = delete;
        if self.relative(p.mask_ctor + 29) == Some(selector)
            && self.named_slot(MASK, p.mask_ctor + 35)
        {
            self.create_mask = self.code_at(p.mask_ctor).unwrap_or(0);
        }
        for (i, name) in FADES.iter().enumerate() {
            let site = p.fade_site + 0x1d0 * i as u32;
            if self.bytes(site, 1) != Some(&[0xe8]) {
                continue;
            }
            let Some(proc) = self.relative(site + 1) else {
                continue;
            };
            let Some(address) = self.code_at(proc) else {
                continue;
            };
            if self.relative(proc + 0x1d) == Some(selector)
                && self.bytes(proc + 0xd2, 6) == Some(b"\xc7\x00\x00\x00\x80\x3f")
                && self.named_slot(name, proc + 0x34)
            {
                self.create_fade[i] = address
            }
        }
        Some(())
    }
}

fn word(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}
fn relative(bytes: &[u8], offset: usize, rva: u32, trailing: u32) -> Option<u32> {
    let delta = word(bytes, offset)? as i32;
    (i64::from(rva) + offset as i64 + 4 + i64::from(trailing) + i64::from(delta))
        .try_into()
        .ok()
}

fn native_name(bytes: &[u8]) -> Option<&str> {
    let bytes = bytes.strip_prefix(b"class ls::_StringView<char> __cdecl ls::GetTypeName<")?;
    let bytes = bytes
        .strip_prefix(b"struct ")
        .or_else(|| bytes.strip_prefix(b"class "))
        .unwrap_or(bytes);
    let end = bytes.windows(7).position(|w| w == b">(void)")?;
    std::str::from_utf8(&bytes[..end])
        .ok()
        .filter(|s| !s.is_empty())
}

pub(super) fn discover(base: usize, image: &'static Image) -> Option<Discovery> {
    let p = image.profile;
    if !base.is_multiple_of(8) || !read(base, 4096) {
        return None;
    }
    let dos = unsafe { std::slice::from_raw_parts(base as *const u8, 4096) };
    if !dos.starts_with(b"MZ") {
        return None;
    }
    let nt = dos.get(word(dos, 0x3c)? as usize..)?;
    if !nt.starts_with(b"PE\0\0\x64\x86")
        || nt.get(24..26)? != [0x0b, 0x02]
        || word(nt, 8)? != p.timestamp
        || word(nt, 24 + 56)? != p.image_size
    {
        return None;
    }
    let start = word(nt, 24 + 20)?;
    let end = start.checked_add(word(nt, 24 + 4)?)?;
    if end <= start
        || end > p.image_size
        || !read(base + p.client_slot as usize, 8)
        || !read(base + p.update_slot as usize, 8)
    {
        return None;
    }
    let mut api = Discovery {
        image,
        base,
        code: base + start as usize..base + end as usize,
        systems: Names::new(),
        components: Names::new(),
        thread_index: 0,
        create_mask: 0,
        create_fade: [0; 2],
        remove_component: 0,
    };
    api.code_at(p.update_proc)?;
    // Linked-effect opacity, shadow bits and override flag written together.
    let fade_store = [
        0xf2, 0x0f, 0x11, 0x42, 0x48, 0x66, 0x89, 0x42, 0x50, 0xc6, 0x42, 0x29, 0x01,
    ];
    if api.bytes(image.fade.linked_effect, fade_store.len())? != fade_store {
        return None;
    }
    let probe = p.update_proc + 0x7a;
    if api.bytes(probe, 3)? != [0x48, 0x8b, 0x3d]
        || api.relative(probe + 3)? != p.client_slot
        || api.bytes(probe + 25, 8)? != b"\x48\x8b\x8f\xa8\x01\x00\x00\xe8"
        || api.bytes(probe + 40, 8)? != b"\x48\x8b\x8f\x90\x00\x00\x00\xe8"
    {
        return None;
    }
    api.read_types()?;
    api.read_requests();
    Some(api)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::abi::BUILDS;
    use sha2::{Digest, Sha256};
    use std::{fs::File, os::windows::io::AsRawHandle};
    use windows_sys::Win32::{Foundation::CloseHandle, System::Memory::*};

    struct Mapping(MEMORY_MAPPED_VIEW_ADDRESS);
    impl Drop for Mapping {
        fn drop(&mut self) {
            unsafe { UnmapViewOfFile(self.0) };
        }
    }

    #[test]
    fn rejects_bad_images_and_type_names() {
        assert!(discover(0, &BUILDS[0]).is_none());
        let bytes = [0u64; 512];
        assert!(discover(bytes.as_ptr() as usize, &BUILDS[1]).is_none());
        assert_eq!(
            native_name(b"class ls::_StringView<char> __cdecl ls::GetTypeName<struct X>(void)"),
            Some("X")
        );
        assert!(native_name(b"X>(void)").is_none());
        assert!(native_name(b"class ls::_StringView<char> __cdecl ls::GetTypeName<").is_none());
        assert!(relative(&(-5i32).to_le_bytes(), 0, 0, 0).is_none());
    }
    /// Set BG3_BIN to the game bin directory. This is read-only inspection:
    /// no executable pages, TLS callbacks, registrations, hooks or game startup.
    #[test]
    #[ignore = "requires both local Steam executables in BG3_BIN"]
    fn installed_profiles() {
        let dir = std::path::PathBuf::from(std::env::var_os("BG3_BIN").expect("BG3_BIN"));
        for (profile, filename) in BUILDS.iter().zip(["bg3_dx11.exe", "bg3.exe"]) {
            let mut file = File::open(dir.join(filename)).unwrap();
            let mut hash = Sha256::new();
            std::io::copy(&mut file, &mut hash).unwrap();
            assert_eq!(format!("{:x}", hash.finalize()), profile.digest);
            let mapping = unsafe {
                let map = CreateFileMappingW(
                    file.as_raw_handle(),
                    std::ptr::null(),
                    PAGE_READONLY | SEC_IMAGE_NO_EXECUTE,
                    0,
                    0,
                    std::ptr::null(),
                );
                assert!(!map.is_null());
                let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
                CloseHandle(map);
                assert!(!view.Value.is_null());
                Mapping(view)
            };
            let base = mapping.0.Value as usize;
            let api = discover(base, profile).expect("unsupported PE layout");
            for name in [
                "ecl::equipment::VisualsVisibilityStateSystem",
                "ecl::VisualSystem",
                "ecl::TimelineSystem",
                "ecl::EquipmentVisualsSystem",
            ] {
                assert!(api.systems.contains_key(name), "{name}");
                // Live system IDs vary between processes. Report only the
                // registration slots so an external observer can resolve them.
                println!(
                    "{filename} {name} id_slot={:#x} client_slot={:#x}",
                    api.systems[name].slot - base,
                    profile.profile.client_slot
                );
            }
            for name in [
                "ls::uuid::Component",
                "ls::VisualComponent",
                "ecl::EquipmentVisualsComponent",
                "ecl::equipment::VisualsVisibilityStateComponent",
                "eoc::WeaponSetComponent",
                "eoc::unsheath::StateComponent",
                "ecl::dummy::UnsheathComponent",
                "eoc::TimelineActorDataComponent",
                "eoc::inventory::OwnerComponent",
                "eoc::inventory::StackComponent",
                "ecl::TLPreviewDummy",
                "gui::registration::VMDialogueDataSingletonComponent",
                "ecl::dialog::DialogInstanceComponent",
                "gui::registration::VMLocalPlayerDataSingletonComponent",
                "gui::registration::VMCharacterDataSingletonComponent",
            ] {
                let registration = api.components.get(name).unwrap_or_else(|| {
                    panic!("{filename} has no component registration for {name}")
                });
                assert!(!registration.event);
                println!(
                    "{filename} {name} id_slot={:#x} image={}",
                    registration.slot - base,
                    profile.digest
                );
            }
            assert!(api.components.contains_key(DESIRED));
            // Check our source for the add-site selector independently of
            // the read-only wardrobe and the supported write operations.
            let constructor = api.relative(api.image.profile.create_site + 27).unwrap();
            assert!(api.named_slot(DESIRED, constructor + 41));
            assert!(api.components["ecl::EquipmentVisualsUpdatedEventOneFrameComponent"].event);
            for proc in [
                api.thread_index,
                api.create_mask,
                api.remove_component,
                api.create_fade[0],
                api.create_fade[1],
            ] {
                assert!(
                    api.code.contains(&proc),
                    "{filename}: missing request binding"
                );
            }
            let p = profile.profile;
            let pe = unsafe { crate::engine::field::<u32>(base, 0x3c) } as usize;
            let preferred = unsafe { crate::engine::field::<usize>(base, pe + 24 + 24) };
            let slot = unsafe { crate::engine::field::<usize>(base, p.update_slot as usize) };
            assert!(
                [base, preferred]
                    .iter()
                    .any(|b| *b + p.update_proc as usize == slot)
            );
            for rva in [
                profile.allocator,
                profile.alloc,
                profile.free,
                profile.create,
                profile.resolve,
                profile.inc,
                profile.dec,
                profile.pose,
                profile.make_dummy,
            ] {
                assert!(api.code_at(rva).is_some());
            }
            println!(
                "{filename}: {} systems, {} component registrations, application callback at {:#x}",
                api.systems.len(),
                api.components.len(),
                p.update_slot
            );
        }
    }
}
