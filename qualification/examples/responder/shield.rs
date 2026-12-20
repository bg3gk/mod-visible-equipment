//! Use a scene with a shield equipped. Placement identifies the melee off-hand
//! mount by slot and does not classify the item occupying it.
use gatekit_sdk as sdk;
use placement::{Correction, Placement};
use ve_placement::placement;

fn adjust(mount: Placement) -> Correction {
    if !cfg!(resident) && mount.slot == 1 {
        Correction {
            apply: 1,
            offset: [0., 0., 0.04],
            ..Correction::SKIP
        }
    } else {
        Correction::SKIP
    }
}

#[cfg(resident)]
#[unsafe(no_mangle)]
/// # Safety
/// Host supplies a process-lifetime API table during initialization.
pub unsafe extern "C" fn GateKitPluginInit(api: *const sdk::Api) -> i32 {
    let Some(host) = (unsafe { sdk::Client::new(api) }) else {
        return 1;
    };
    let service = sdk::import_service!(placement, "Melee off-hand placement");
    i32::from(!host.respond(service, sdk::replaceable_handler!(placement, adjust)))
}

#[cfg(not(resident))]
sdk::native_responder!(placement, adjust);

#[test]
fn only_the_replacement_moves_the_off_hand() {
    let handler = sdk::handler!(placement, adjust);
    let mut mount = Placement::decode(&[0; Placement::SIZE]).unwrap();
    mount.rotation = [0., 0., 0., 1.];
    mount.scale = 1.;
    for slot in [0, 1, 2, 3, u32::MAX] {
        mount.slot = slot;
        let mut input = [0; Placement::SIZE];
        mount.encode(&mut input).unwrap();
        let mut output = [0; Correction::SIZE];
        // SAFETY: One complete request and a disjoint response buffer.
        let status = unsafe {
            handler(
                input.as_ptr(),
                input.len(),
                output.as_mut_ptr(),
                output.len(),
            )
        };
        assert_eq!(status, 0);
        let correction = Correction::decode(&output).unwrap();
        if cfg!(resident) || slot != 1 {
            assert_eq!(correction, Correction::SKIP);
        } else {
            assert_eq!(correction.apply, 1);
            assert_eq!(correction.offset, [0., 0., 0.04]);
            assert_eq!(correction.rotation, [0., 0., 0., 1.]);
            assert_eq!(correction.scale, 1.);
        }
    }
}
