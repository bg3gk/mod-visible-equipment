//! Keep the placement handler active while abstaining on every slot.
#![no_std]
use placement::{Correction, Placement};
use ve_placement::placement;

fn adjust(_mount: Placement) -> Correction {
    Correction::SKIP
}

gatekit_sdk::wasm_handler!(placement, adjust);

gatekit_sdk::wasm_guest!();
