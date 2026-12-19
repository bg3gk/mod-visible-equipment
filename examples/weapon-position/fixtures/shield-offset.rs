//! Move only the melee off-hand mount. The test scene must supply a shield.
#![no_std]
use placement::{Correction, Placement};
use ve_placement::placement;

fn adjust(mount: Placement) -> Correction {
    if mount.slot == 1 {
        Correction {
            apply: 1,
            offset: [0., 0., 0.04],
            ..Correction::SKIP
        }
    } else {
        Correction::SKIP
    }
}

gatekit_sdk::wasm_handler!(placement, adjust);

gatekit_sdk::wasm_guest!();
