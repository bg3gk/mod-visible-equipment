//! A valid guest with a different required operation. An active placement
//! contributor cannot acquire this import in a code-only replacement.
#![no_std]
use gatekit_sdk::visibility;

fn observe(_: visibility::Observation) -> visibility::Resolution {
    visibility::Resolution::propose(None)
}

gatekit_sdk::wasm_handler!(visibility, observe);
gatekit_sdk::wasm_guest!();
