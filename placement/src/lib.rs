//! Shared wire types for the Visible Equipment fit phase.
#![no_std]
#![forbid(unsafe_code)]

pub const RANGED_MAIN_HAND: u32 = 2;

gatekit_sdk::service! {
    pub mod placement {
        operation: "gwynerva/visible-equipment/placement.adjust",
        generation: 1,
        side: "client",
        phase: "fit",
        description: "Propose one correction from the original bone-local pose before dependent mounts. Add metres, right-multiply XYZW rotation and multiply scale. The full correction must stay within 5 cm, 15 degrees and 75–125 percent. Opaque identities expire with this pass.",
        request Placement {
            slot: u32, bone: i32, world: u64, entity: u64, item: u64,
            model: u64, skeleton: u64, generation: u64, pass: u64,
            owner: [u8; 36], position: [f32; 3], rotation: [f32; 4], scale: f32
        },
        response Correction {
            apply: u32, offset: [f32; 3], rotation: [f32; 4], scale: f32
        }
    }
}

impl placement::Correction {
    pub const SKIP: Self = Self {
        apply: 0,
        offset: [0.; 3],
        rotation: [0., 0., 0., 1.],
        scale: 1.,
    };
}
