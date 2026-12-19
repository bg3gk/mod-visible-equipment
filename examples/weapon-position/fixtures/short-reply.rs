//! Produce a valid correction, then report an incomplete batch. Host must
//! discard every result, including the valid prefix, and retire this handler.
#![no_std]
use core::sync::atomic::{AtomicBool, Ordering};
use placement::{Correction, Placement};
use ve_placement::{RANGED_MAIN_HAND, placement};

static RANGED: AtomicBool = AtomicBool::new(false);

fn adjust(mount: Placement) -> Correction {
    if mount.slot != RANGED_MAIN_HAND {
        return Correction::SKIP;
    }
    RANGED.store(true, Ordering::Relaxed);
    Correction {
        apply: 1,
        offset: [0., 0., 0.005],
        ..Correction::SKIP
    }
}

#[unsafe(export_name = placement!())]
pub extern "C" fn short_reply(length: i32) -> i32 {
    let written = gatekit_sdk::services::wasm::dispatch(length, adjust);
    if RANGED.swap(false, Ordering::Relaxed) && written > 0 {
        written - 1
    } else {
        written
    }
}

gatekit_sdk::wasm_guest!();
