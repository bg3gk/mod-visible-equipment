//! Steam 27290467. All function addresses are image relative. Never use a
//! default profile when the client cannot be positively identified.
pub(crate) mod draw;
pub(crate) mod noesis;
use super::discovery::{self, Discovery};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug)]
pub struct Image {
    pub digest: &'static str,
    pub renderer: &'static str,
    pub allocator: u32,
    pub alloc: u32,
    pub free: u32,
    pub strings: u32,
    pub create: u32,
    pub resolve: u32,
    pub inc: u32,
    pub dec: u32,
    pub banks: u32,
    pub pose: u32,
    pub make_dummy: u32,
    pub setup_dummy: u32,
    pub prepare_dummy: u32,
    pub load_dummy: u32,
    pub add_to_scene: u32,
    pub destroy_dummy: u32,
    pub resources: u32,
    pub templates: u32,
    pub stats: u32,
    pub spells: u32,
    pub play_effect: u32,
    pub noesis: &'static noesis::Layout,
    pub fade: Fade,
    pub find_cloth: u32,
    pub wares: Wares,
    pub consume: Consume,
    pub reader: Reader,
    pub vk: Vulkan,
    pub(super) profile: Profile,
}
#[derive(Clone, Copy, Debug)]
pub struct Fade {
    pub insert: u32,
    pub remove: u32,
    pub linked_effect: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct Wares {
    pub initial: u32,
    pub update: u32,
    pub target: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct Consume {
    pub call: u32,
    pub constructor: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct Reader {
    pub roots: u32,
    pub open: u32,
    pub close: u32,
    pub release: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct Vulkan {
    pub renderer: u32,
    pub release_stream: u32,
    pub allocate_stream: u32,
    pub store_cloth: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct Profile {
    pub timestamp: u32,
    pub image_size: u32,
    pub update_slot: u32,
    pub update_proc: u32,
    pub client_slot: u32,
    pub systems: u32,
    pub components: u32,
    pub events: u32,
    pub create_site: u32,
    pub remove_site: u32,
    pub mask_ctor: u32,
    pub fade_site: u32,
}

pub(super) const BUILDS: [Image; 2] = [
    Image {
        digest: "96c77045bd06acf4821a0e3c7a44938b51adba19b41d696289693878177c2791",
        noesis: &noesis::DX11,
        fade: Fade {
            insert: 0x720010,
            remove: 0x782110,
            linked_effect: 0x3f8f611,
        },
        renderer: "DX11",
        allocator: 0x40ea530,
        alloc: 0x41704e0,
        free: 0x41705c0,
        strings: 0x604c320,
        create: 0x4195070,
        resolve: 0x40f7ea0,
        inc: 0x4170d20,
        dec: 0x4195470,
        banks: 0x6048930,
        pose: 0x3a1f540,
        make_dummy: 0x42350f0,
        setup_dummy: 0x4234050,
        prepare_dummy: 0x4235af0,
        load_dummy: 0x4235ef0,
        add_to_scene: 0x4236320,
        destroy_dummy: 0x1d3caa0,
        resources: 0x6048958,
        templates: 0x6048940,
        stats: 0x5fff858,
        spells: 0x5fff860,
        play_effect: 0x3b1d000,
        find_cloth: 0x1a0c590,
        wares: Wares {
            initial: 0x1308411,
            update: 0x130feb9,
            target: 0x20ee2d0,
        },
        consume: Consume {
            call: 0x16c0740,
            constructor: 0x14cc920,
        },
        reader: Reader {
            roots: 0x604c140,
            open: 0x411cc00,
            close: 0x411d750,
            release: 0x5f0650,
        },
        vk: Vulkan {
            renderer: 0,
            release_stream: 0,
            allocate_stream: 0,
            store_cloth: 0,
        },
        profile: Profile {
            timestamp: 0x6afdb17e,
            image_size: 0x65b6000,
            update_slot: 0x549b1c0,
            update_proc: 0x5889e0,
            client_slot: 0x5fdb270,
            systems: 0x604ee68,
            components: 0x604f2e8,
            events: 0x604d690,
            create_site: 0x199ca73,
            remove_site: 0x199c7d8,
            mask_ctor: 0x4236b70,
            fade_site: 0x18e1755,
        },
    },
    Image {
        digest: "0df32923e017924500ffb0cf7434075fb0dbc9bec8d17c24e08147674e5990d8",
        noesis: &noesis::VULKAN,
        fade: Fade {
            insert: 0x7210b0,
            remove: 0x7831b0,
            linked_effect: 0x3f92921,
        },
        renderer: "Vulkan",
        allocator: 0x4120b10,
        alloc: 0x41a6a00,
        free: 0x41a6ae0,
        strings: 0x62d5ad0,
        create: 0x41cb590,
        resolve: 0x412e480,
        inc: 0x41a7240,
        dec: 0x41cb990,
        banks: 0x62d2088,
        pose: 0x3a1f310,
        make_dummy: 0x426b960,
        setup_dummy: 0x426a8c0,
        prepare_dummy: 0x426c360,
        load_dummy: 0x426c760,
        add_to_scene: 0x426cb90,
        destroy_dummy: 0x1d3ded0,
        resources: 0x62d20b0,
        templates: 0x62d2098,
        stats: 0x6289178,
        spells: 0x6289180,
        play_effect: 0x3b1d3f0,
        find_cloth: 0x1a0d990,
        wares: Wares {
            initial: 0x1309471,
            update: 0x1310f19,
            target: 0x20ef1c0,
        },
        consume: Consume {
            call: 0x16c17b0,
            constructor: 0x14cd970,
        },
        reader: Reader {
            roots: 0x62d58f0,
            open: 0x41530a0,
            close: 0x4153bf0,
            release: 0x5f1670,
        },
        vk: Vulkan {
            renderer: 0x625e608,
            release_stream: 0x408f090,
            allocate_stream: 0x408ec70,
            store_cloth: 0x408f1e0,
        },
        profile: Profile {
            timestamp: 0x6aff07e4,
            image_size: 0x6840000,
            update_slot: 0x54afe00,
            update_proc: 0x589930,
            client_slot: 0x6264c10,
            systems: 0x62d8618,
            components: 0x62d8a98,
            events: 0x62d6e40,
            create_site: 0x199dea3,
            remove_site: 0x199dc08,
            mask_ctor: 0x426d3e0,
            fade_site: 0x18e2b85,
        },
    },
];

static CLIENT: OnceLock<Discovery> = OnceLock::new();

pub(super) fn api() -> Option<&'static Discovery> {
    CLIENT.get()
}
pub fn base() -> usize {
    api().map_or(0, |d| d.base)
}
pub fn build() -> &'static Image {
    api().expect("game bindings not initialized").image
}
pub fn at(rva: u32) -> usize {
    api()
        .filter(|d| rva != 0 && rva < d.image.profile.image_size)
        .map_or(0, |d| d.base + rva as usize)
}

/// Called by the loader after hashing the executable on disk. Validate the
/// in-memory registration tables separately before publishing any pointers.
pub fn setup(base: usize, digest: &str) -> bool {
    let Some(image) = BUILDS.iter().find(|i| i.digest == digest) else {
        return false;
    };
    if let Some(api) = api() {
        return api.base == base && api.image.digest == digest;
    }
    let Some(api) = discovery::discover(base, image) else {
        return false;
    };
    CLIENT.set(api).is_ok()
}
