//! Exercise Wasmi fuel exhaustion inside a call after successful registration.
#![no_std]
use placement::{Correction, Placement};
use ve_placement::{RANGED_MAIN_HAND, placement};

fn exhaust(item: Placement) -> Correction {
    if item.slot == RANGED_MAIN_HAND {
        loop {
            core::hint::spin_loop();
        }
    }
    Correction::SKIP
}

gatekit_sdk::wasm_handler!(placement, exhaust);

gatekit_sdk::wasm_guest!();
