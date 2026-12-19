//! Measured local poses and waist landmarks. All data is embedded at build
//! time. Skeleton identity alone does not imply that a creature is humanoid.
use crate::engine::actor::{Profile, ProfileId};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};
pub(super) use ve_fit::profiles::DB;
fn natural_family(id: &str, visual: &str) -> bool {
    match id {
        "0800cd38-a64a-107e-fbd2-5fa01e8fe916" => visual == "c475b09c-5f92-79f1-33b5-d0f666adca9e",
        _ => DB.excluded.contains(id),
    }
}
/// Unknown custom races need a torso, a pair of hip anchors and compatible
/// upper-body sockets. Consult the displayed form, not the owner's ancestry.
pub fn natural(visual: Option<Profile<'_>>) -> bool {
    static CACHE: LazyLock<Mutex<HashMap<ProfileId, bool>>> = LazyLock::new(Default::default);
    let Some(profile) = visual else { return true };
    let key = profile.identity();
    let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(&result) = cache.get(&key) {
        return result;
    }
    let (id, visual) = profile.labels();
    let mut incompatible = natural_family(&id, &visual);
    if !incompatible {
        let mut flags = 0u8;
        for bone in profile.bones() {
            flags |= match bone.as_str() {
                "Root_M" | "Pelvis_M" => 1,
                "Spine1_M" | "Spine2_M" => 2,
                "Hip_L" | "Dummy_Sheath_Hip_L" | "Thigh_L" => 4,
                "Hip_R" | "Dummy_Sheath_Hip_R" | "Thigh_R" => 8,
                "Dummy_Sheath_Upper_L" | "Shoulder_L" | "UpperArm_L" => 16,
                "Dummy_Sheath_Upper_R" | "Shoulder_R" | "UpperArm_R" => 32,
                _ => 0,
            };
            if flags == 63 {
                break;
            }
        }
        incompatible = flags != 63;
    }
    if cache.len() >= 1024 {
        cache.clear()
    }
    cache.insert(key, incompatible);
    incompatible
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skip_imp_and_apostle_but_allow_goblins() {
        for id in [
            "1e2dd487-c282-52e4-38e4-291d9a901a98",
            "ed567ec2-c01e-cafe-fb71-a0d865bd88dd",
        ] {
            assert!(natural_family(id, ""));
        }
        for id in [
            "db6f2d6d-6d3f-8b36-2e13-ed1dec889a2d",
            "9268a3a5-ddaf-67e0-45c1-5d003060262e",
        ] {
            assert!(!natural_family(id, ""));
        }
    }
    #[test]
    fn profiles_keep_vectors_and_names() {
        assert_eq!(DB.planes.len(), 752);
        assert_eq!(DB.spine.len(), 400);
        assert_eq!(DB.hips.len(), 80);
        assert_eq!(DB.waist.len(), 91);
        assert!(natural_family("06bbb4a6-15ed-e626-5ddc-45bf6f3a6a64", ""));
        assert!(!natural_family("0800cd38-a64a-107e-fbd2-5fa01e8fe916", ""));
        assert!(natural_family(
            "0800cd38-a64a-107e-fbd2-5fa01e8fe916",
            "c475b09c-5f92-79f1-33b5-d0f666adca9e"
        ));
    }
}
