use ve_placement::{
    RANGED_MAIN_HAND,
    placement::{Correction, Placement, SERVICE},
};

#[test]
fn fit_requests_keep_instance_and_pass_identities_separate() {
    assert_eq!(
        SERVICE.operation,
        "gwynerva/visible-equipment/placement.adjust"
    );
    assert_eq!(
        (SERVICE.generation, SERVICE.side, SERVICE.phase),
        (1, "client", "fit")
    );
    assert_eq!((SERVICE.request.size, SERVICE.response.size), (132, 36));
    let id = 1_u64 << 53;
    let base = Placement {
        slot: RANGED_MAIN_HAND,
        bone: 27,
        world: id,
        entity: id + 1,
        item: id + 2,
        model: id + 3,
        skeleton: id + 4,
        generation: u64::MAX - 1,
        pass: u64::MAX,
        owner: *b"00000000-0000-4000-8000-000000000001",
        position: [-0.03, 0.01, 0.1],
        rotation: [0.5, -0.5, 0.5, 0.5],
        scale: 1.2,
    };
    let mut bytes = [0; Placement::SIZE];
    base.encode(&mut bytes).unwrap();
    assert_eq!(Placement::decode(&bytes), Some(base));
    assert_eq!(&bytes[..4], &2u32.to_le_bytes());
    for (part, expected) in bytes[8..64].as_chunks::<8>().0.iter().zip([
        base.world,
        base.entity,
        base.item,
        base.model,
        base.skeleton,
        base.generation,
        base.pass,
    ]) {
        assert_eq!(part, &expected.to_le_bytes());
    }
    assert_eq!(&bytes[64..100], &base.owner);
    assert_eq!(Placement::decode(&bytes[..bytes.len() - 1]), None);
}

#[test]
fn neutral_and_active_corrections_are_distinct_and_malformed_replies_fail() {
    let mut bytes = [0; Correction::SIZE];
    Correction::SKIP.encode(&mut bytes).unwrap();
    assert_eq!(Correction::decode(&bytes), Some(Correction::SKIP));
    assert_eq!(&bytes[..28], &[0; 28]);
    assert_eq!(&bytes[28..], [1f32.to_le_bytes(); 2].as_flattened());
    let active = Correction {
        apply: 1,
        offset: [0., 0., 0.005],
        ..Correction::SKIP
    };
    active.encode(&mut bytes).unwrap();
    assert_eq!(&bytes[..4], &1u32.to_le_bytes());
    assert_eq!(&bytes[12..16], &0.005f32.to_le_bytes());
    assert_eq!(Correction::decode(&bytes), Some(active));
    assert_eq!(Correction::decode(&bytes[..bytes.len() - 1]), None);
    for at in (4..Correction::SIZE).step_by(4) {
        let mut bad = bytes;
        bad[at..at + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert_eq!(Correction::decode(&bad), None);
    }
}
