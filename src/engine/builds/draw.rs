//! Exact client signatures for the single-object draws. Only hashes are
//! distributed. The caller, target and packet consumer must all be unchanged.
use crate::engine::{at, build, read};
use sha2::{Digest, Sha256};

pub(crate) struct Profile {
    pub site: u32,
    pub draw: u32,
    pub prepare: u32,
    pub indexed: u32,
    pub instance_sites: &'static [u32],
    pub instance_draw: u32,
    pub skin_slots: [u32; 2],
    pub animated: u32,
    pub plain: u32,
    checks: &'static [(u32, usize, &'static str)],
}

pub(crate) const DX_DISPATCH: u32 = 0x40c9423;
pub(crate) const DX_PREPARE: u32 = 0x40ccae0;
pub(crate) const VK_BIND: u32 = 0x40f3720;

pub(crate) const DX11: Profile = Profile {
    site: 0x3c5fa45,
    draw: 0x4082590,
    prepare: 0x40f9f00,
    indexed: 0,
    instance_sites: &[0x3c5fa3e],
    instance_draw: 0x4082600,
    skin_slots: [0x58c3b20, 0x58ba1a8],
    animated: 0x3dd25a0,
    plain: 0x3c61700,
    checks: &[
        (
            0x3dd25a0,
            0x84,
            "2281149c4d8cb460d206fe531a13db123aed8414ac80be1abfd76b0eb8ebc833",
        ),
        (
            0x3c61700,
            0x34,
            "241179b43603690a368c382ee42fd198546938837ef165c8ad790a9c1e5c11a5",
        ),
        (
            0x4082600,
            0x78,
            "5ef5952a8b8ea225c254bcbbb001f606f458c90330da0c3a53ecaf8b20a9fabb",
        ),
        (
            0x40c9445,
            0x41,
            "f7bce788e92ce7f12642b53821fd6f7cf43ad4a29f0cba35ece51bce9a6c7a04",
        ),
        (
            0x3c5f420,
            0x62a,
            "16d6427a55c0c914578bef8f112acb644251fbc6875b5ef39474553f928834d0",
        ),
        (
            0x4082590,
            0x62,
            "101ffafe10e83d1effa06b48bee54bccd6bf44af847ae821e4394fe82e0175db",
        ),
        (
            0x40f9f00,
            0x5d,
            "0fe417aab7a8b2db0058eed272e800dd2d3136e34ebd34dc24b89917dec6c340",
        ),
        (
            0x40c9414,
            0x2c,
            "a3b126bf56f62ab4cbf637740553b37bd2caf8aaf6b52ceecfb766deca88bd0f",
        ),
    ],
};
pub(crate) const VK: Profile = Profile {
    site: 0x3c601e9,
    draw: 0x4098290,
    prepare: 0x40963b0,
    indexed: 0x4095ee0,
    // The two material branches converge for direct draws, but each issues
    // its own batch call. Both lie inside the checked Render function.
    instance_sites: &[0x3c5fd3d, 0x3c601b4],
    instance_draw: 0x40982e0,
    skin_slots: [0x58d85e8, 0x58cec98],
    animated: 0x3dd14d0,
    plain: 0x3c61fc0,
    checks: &[
        (
            0x3dd14d0,
            0x84,
            "2281149c4d8cb460d206fe531a13db123aed8414ac80be1abfd76b0eb8ebc833",
        ),
        (
            0x3c61fc0,
            0x34,
            "241179b43603690a368c382ee42fd198546938837ef165c8ad790a9c1e5c11a5",
        ),
        (
            0x40f3480,
            0x1ec,
            "6d5d09fa68033bb93b77a63b83c85bdff4952cd73ebe7c768b256ea48fe85ca1",
        ),
        (
            0x4095902,
            0xd1,
            "d67f7798574725885e042fb6627eaa49d432471b361c251368f5c87a728df911",
        ),
        (
            0x4096000,
            0x92,
            "13cff886df9f777ea7c214274273f02a6afdd416961fd54d3de53d4c1d7abcda",
        ),
        (
            0x40982e0,
            0x61,
            "55b88c89d26b94c2cf8502714cac10b3795ba74d6f93cd41e1afa4d5bf8a0457",
        ),
        (
            0x4095f90,
            0x65,
            "dd1b587391c20f83eb1d889a3899c6088ea9c3b74e67c7bb422dacf0ca71bc30",
        ),
        (
            VK_BIND,
            0x73,
            "5fa3b6cded969180b91dbb2b0de6f79f068123ce817ef456edb89bf4ac31dd18",
        ),
        (
            0x3c5f9d0,
            0x81e,
            "cb9cacc1a6d2956d8de473d3f405c00b88bf84f7dd250ab45d3e1dbf140fbad0",
        ),
        (
            0x4098290,
            0x4a,
            "1e4bd773bc781c406de7c0964aa6d7a8ad6ff2d564c691b4e774c2190f4ff02c",
        ),
        (
            0x40963b0,
            0x79,
            "ce02d6b16631366012597cdf2939e7a67ea1eaf4abe0ec0263e981a52076cb34",
        ),
        (
            0x4095ee0,
            0xa7,
            "c722348935adb254f20b6fb335e5abb0e39f810f8f26aeb10972188c7bcf4f6d",
        ),
    ],
};

pub(crate) fn active() -> Option<&'static Profile> {
    let profile = match build().renderer {
        "DX11" => &DX11,
        "Vulkan" => &VK,
        _ => return None,
    };
    for &(rva, len, sha) in profile.checks {
        let p = at(rva);
        if !read(p, len) {
            return None;
        }
        let code = unsafe { std::slice::from_raw_parts(p as *const u8, len) };
        if format!("{:x}", Sha256::digest(code)) != sha {
            return None;
        }
    }
    Some(profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires both local Steam executables in BG3_BIN"]
    fn signatures_and_direct_calls() {
        let bin = std::path::PathBuf::from(std::env::var_os("BG3_BIN").expect("BG3_BIN"));
        for (file, profile) in [("bg3_dx11.exe", DX11), ("bg3.exe", VK)] {
            let image = std::fs::read(bin.join(file)).unwrap();
            let word = |p: usize| u32::from_le_bytes(image[p..p + 4].try_into().unwrap()) as usize;
            let nt = word(0x3c);
            let sections = nt + 24 + (word(nt + 20) & 65535);
            assert!(image[sections..].starts_with(b".text\0"));
            let offset = |rva: u32| rva as usize - word(sections + 12) + word(sections + 20);
            let data = sections + 40;
            for slot in profile.skin_slots {
                let position = slot as usize - word(data + 12) + word(data + 20);
                let native = u64::from_le_bytes(image[position..position + 8].try_into().unwrap());
                assert_eq!(native, 0x140000000 + profile.animated as u64);
            }
            for &(rva, len, sha) in profile.checks {
                let p = offset(rva);
                assert_eq!(format!("{:x}", Sha256::digest(&image[p..p + len])), sha);
            }
            if profile.indexed == 0 {
                let p = offset(DX_DISPATCH);
                assert_eq!(image[p], 0xe8);
                assert_eq!(DX_DISPATCH + 5 + word(p + 1) as u32, DX_PREPARE);
            }
            let p = offset(profile.site);
            assert_eq!(image[p], 0xe8);
            assert_eq!(word(p + 1) as u32 + profile.site + 5, profile.draw);
            assert!((profile.site + 1) % 16 <= 12);
            for &site in profile.instance_sites {
                let p = offset(site);
                assert_eq!(image[p], 0xe8);
                assert_eq!(word(p + 1) as u32 + site + 5, profile.instance_draw);
                match (site + 1) % 16 {
                    0..=12 => {}
                    14 => {
                        assert_eq!(&image[p + 5..p + 10], &[0xe9, 0xa7, 4, 0, 0]);
                        assert_eq!(&image[p - 4..p], &[0x44, 0x8b, 0x47, 0x14]);
                    }
                    15 => {
                        assert_eq!(profile.instance_draw % 256, 0);
                        assert_eq!(&image[p + 5..p + 7], &[0xeb, 5]);
                    }
                    _ => panic!("unhandled call alignment"),
                }
            }
        }
    }
}
