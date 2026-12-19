//! The module loads successfully but a ranged placement call traps.
#![no_std]
use placement::{Correction, Placement};
use ve_placement::{RANGED_MAIN_HAND, placement};

fn fail(item: Placement) -> Correction {
    if item.slot == RANGED_MAIN_HAND {
        core::arch::wasm32::unreachable()
    }
    Correction::SKIP
}

gatekit_sdk::wasm_handler!(placement, fail);

gatekit_sdk::wasm_guest!();
