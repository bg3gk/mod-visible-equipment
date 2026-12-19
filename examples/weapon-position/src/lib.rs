#![no_std]

use placement::{Correction, Placement};
use ve_placement::{RANGED_MAIN_HAND, placement};

fn adjust(item: Placement) -> Correction {
    if item.slot == RANGED_MAIN_HAND {
        Correction {
            apply: 1,
            offset: [0., 0., 0.005],
            ..Correction::SKIP
        }
    } else {
        Correction::SKIP
    }
}

gatekit_sdk::wasm_handler!(placement, adjust);

gatekit_sdk::wasm_guest!();
