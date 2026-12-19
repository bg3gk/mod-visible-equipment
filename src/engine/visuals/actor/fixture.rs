//! Exercise the Windows page checks on a local visual without installing a
//! client image. No method is called through the synthetic table.
use super::*;
use crate::engine::{Bone, RigSlot, posed_at};
use std::ptr;

const POSE: usize = 0x42;

fn with_visual(test: impl FnOnce(&mut Visual, &mut Rig)) {
    let mut methods = [0usize; 11];
    methods[10] = POSE;
    let mut bones = [Bone::default(); 128];
    let mut rig = Rig {
        methods: methods.as_mut_ptr(),
        ragdoll: Name::default(),
        id: Name { id: 18 },
        rest: [0; 0x30],
        bones: bones.as_mut_ptr(),
        groups: [0; 0x40],
        sockets: Default::default(),
        count: bones.len() as u16,
    };
    let mut slot = RigSlot {
        rig: &raw mut rig,
        ..Default::default()
    };
    let mut slots = &raw mut slot;
    let mut root = Visual {
        scene: 77,
        resource: 33,
        skeletons: &raw mut slots,
        capacity: 1,
        count: 1,
        ..Default::default()
    };
    test(&mut root, &mut rig)
}

fn identify(handle: Handle, root: &Visual, rig: &Rig) -> Part {
    let key = root.rig();
    let posed = ptr::eq(key, rig) && posed_at(rig, POSE);
    Part::from_rig(handle, root, key as usize, posed.then_some(rig))
}

#[test]
fn rechecking_the_same_slot_requires_the_same_posed_bone_table() {
    with_visual(|root, rig| {
        assert!(posed_at(rig, POSE));
        assert!(!posed_at(rig, 0));
        assert!(!posed_at(rig, POSE + 1));
        let actor = Identity {
            root: identify(4, root, rig),
            ..Identity::default()
        };
        let attached = |v: &Visual, r: &Rig| actor.attached(v, |h, v| identify(h, v, r)).is_some();
        assert!(attached(root, rig));
        rig.count -= 1;
        assert!(!attached(root, rig));
        rig.count += 1;
        let bones = rig.bones;
        let mut other = [Bone::default(); 128];
        rig.bones = other.as_mut_ptr();
        assert!(!attached(root, rig));
        rig.bones = bones;
        assert!(attached(root, rig));
        root.count = 0;
        assert!(!attached(root, rig));
    });
}

#[test]
#[ignore = "release timing of one displayed rig revalidation without the ECS lookup"]
fn displayed_rig_timings() {
    use std::{hint::black_box, time::Instant};
    const SAMPLES: usize = 8192;
    with_visual(|root, rig| {
        let actor = Identity {
            root: identify(4, root, rig),
            ..Identity::default()
        };
        let current = Wearer { id: actor, root };
        let measure = |verify: bool| {
            let start = Instant::now();
            for _ in 0..SAMPLES {
                let wearer = if verify {
                    black_box(actor)
                        .attached(black_box(root), |h, v| identify(h, v, rig))
                        .unwrap()
                } else {
                    black_box(current)
                };
                black_box((wearer.front(), wearer.scale()));
            }
            start.elapsed().as_secs_f64() * 1e9 / SAMPLES as f64
        };
        measure(false);
        measure(true);
        for pair in 0..5 {
            let first = measure(pair % 2 != 0);
            let second = measure(pair % 2 == 0);
            let (read, verify) = if pair % 2 == 0 {
                (first, second)
            } else {
                (second, first)
            };
            println!(
                "rig samples={SAMPLES} pair={pair} read_ns={read:.2} verify_read_ns={verify:.2} delta_ns={:.2}",
                verify - read
            );
        }
    })
}
