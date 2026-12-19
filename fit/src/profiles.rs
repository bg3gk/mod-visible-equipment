//! Measured skeleton data for equipment placement.
use crate::Pose;
use glam::{Quat, Vec3};
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};
pub struct Profile(Vec<&'static str>);
impl Profile {
    pub fn text(&self, i: usize) -> &'static str {
        self.0.get(i).copied().unwrap_or("")
    }
    pub fn index(&self) -> i32 {
        self.text(2).parse().unwrap_or(-1)
    }
    pub fn scalar(&self, i: usize) -> f32 {
        self.text(i).parse().unwrap_or_default()
    }
    pub fn four(&self, i: usize) -> [f32; 4] {
        let mut a = [0.; 4];
        for (v, s) in a.iter_mut().zip(self.text(i).split_whitespace()) {
            *v = s.parse().unwrap_or_default();
        }
        a
    }
    pub fn vector(&self, i: usize) -> Vec3 {
        let [x, y, z, _] = self.four(i);
        Vec3::new(x, y, z)
    }
    pub fn rotation(&self, i: usize) -> Option<Quat> {
        let q = Quat::from_array(self.four(i));
        (q.length_squared() > 0.5).then(|| q.normalize())
    }
}
pub struct Library {
    pub waist: HashMap<&'static str, Profile>,
    pub planes: HashMap<(&'static str, &'static str), Profile>,
    pub spine: HashMap<(&'static str, &'static str), Profile>,
    pub hips: HashMap<(&'static str, &'static str), Profile>,
    pub excluded: HashSet<&'static str>,
}
pub static DB: LazyLock<Library> = LazyLock::new(|| {
    let rows = |file: &'static str| {
        file.lines()
            .skip(1)
            .map(|line| Profile(line.split(',').collect()))
    };
    let map = |file| rows(file).map(|p| ((p.text(0), p.text(1)), p)).collect();
    let mut excluded: HashSet<_> = rows(include_str!("../../assets/profiles/natural_forms.csv"))
        .map(|p| p.text(0))
        .collect();
    let waist = rows(include_str!("../../assets/profiles/belt_rigs.csv"))
        .map(|p| {
            if matches!(
                p.text(7),
                "BASE_Monstrosity_Minotaur"
                    | "LOW_DevilsFee_Imp_Ranged"
                    | "BASE_Ogres"
                    | "BASE_WoodWoads"
                    | "BASE_WATCHER_Steel_Bipedal_A"
                    | "BASE_Drider"
                    | "ApostleOfMyrkul"
                    | "BASE_Monstrosity_Ettercap"
                    | "Myconid_Slender"
                    | "Myconid_Burly"
                    | "Automaton_A"
                    | "BASE_Myrmidon"
                    | "Myrmidon_Water"
            ) {
                excluded.insert(p.text(0));
            }
            (p.text(0), p)
        })
        .collect();
    Library {
        waist,
        excluded,
        planes: map(include_str!("../../assets/profiles/planes.csv")),
        spine: map(include_str!("../../assets/profiles/spine.csv")),
        hips: map(include_str!("../../assets/profiles/hips.csv")),
    }
});
impl Library {
    pub fn waist(&self, id: &str) -> Option<&Profile> {
        self.waist.get(id)
    }
    pub fn plane<'a>(&'a self, id: &'a str, key: &'a str) -> Option<&'a Profile> {
        self.planes.get(&(id, key))
    }
    pub fn spine<'a>(&'a self, id: &'a str, key: &'a str) -> Option<&'a Profile> {
        self.spine.get(&(id, key))
    }
    pub fn hip<'a>(&'a self, id: &'a str, key: &'a str) -> Option<&'a Profile> {
        self.hips.get(&(id, key))
    }
}

pub fn hand_crossbow(
    rig: &str,
    race: &str,
    width: f32,
    plane: bool,
    left: bool,
    shield: bool,
    bone: impl Fn(&str) -> Option<i32>,
) -> Option<(i32, Pose)> {
    let hip = if left { "Hip_L" } else { "Hip_R" };
    let socket = bone(if left {
        "Dummy_Sheath_Hip_L"
    } else {
        "Dummy_Sheath_Hip_R"
    });
    if let Some(index) = socket {
        if plane
            && let Some(p) = DB.plane(rig, hip).filter(|p| p.index() == index)
            && let Some(rotation) = p.rotation(15)
        {
            return Some((
                index,
                Pose {
                    rotation,
                    position: p.vector(17),
                },
            ));
        }
        if let Some(p) = DB.hip(rig, hip).filter(|p| p.index() == index) {
            let col = if shield { 7 } else { 3 };
            if let Some(rotation) = p.rotation(col) {
                let mut position = p.vector(col + 1);
                if matches!(
                    race,
                    "f1b3f884-4029-4f0f-b158-1f9fe0ae5a0d"
                        | "2cf6c770-24ab-4608-9617-d1e46c11ab55"
                        | "3560f4a2-c0b8-4f8b-baf8-6b6eaef0c160"
                        | "0c6f801e-74fc-492a-ab25-3ca9604156b4"
                ) {
                    let (out, side) = match (rig, shield, left) {
                        ("26b5486d-fc27-592a-44f4-422eb7f0231e", true, true) => (0.010, 0.010),
                        ("26b5486d-fc27-592a-44f4-422eb7f0231e", true, false) => (0.025, 0.005),
                        ("26b5486d-fc27-592a-44f4-422eb7f0231e", false, true) => (0.075, 0.),
                        ("26b5486d-fc27-592a-44f4-422eb7f0231e", false, false) => (0.070, 0.010),
                        ("831fd72b-b887-d8fe-50b4-7cf8b376ad28", true, true) => (0.015, 0.005),
                        ("831fd72b-b887-d8fe-50b4-7cf8b376ad28", true, false) => (0.025, 0.),
                        ("831fd72b-b887-d8fe-50b4-7cf8b376ad28", false, true) => (0.055, 0.010),
                        ("831fd72b-b887-d8fe-50b4-7cf8b376ad28", false, false) => (0.050, 0.020),
                        _ => (0., 0.),
                    };
                    position -= p.vector(5) * out + p.vector(6) * side;
                }
                return Some((index, Pose { rotation, position }));
            }
        }
    }
    if plane
        && let Some(p) = DB.spine(rig, if left { "Belt_L" } else { "Belt_R" })
        && let Some(index) = bone(p.text(3))
        && p.index() == index
        && let Some(rotation) = p.rotation(4)
    {
        return Some((
            index,
            Pose {
                rotation,
                position: p.vector(5),
            },
        ));
    }
    for key in [
        if left {
            "Dummy_Sheath_Hip_L"
        } else {
            "Dummy_Sheath_Hip_R"
        },
        hip,
        if left { "Thigh_L" } else { "Thigh_R" },
        if left { "UpperLeg_L" } else { "UpperLeg_R" },
    ] {
        if let Some(index) = bone(key) {
            return Some((index, Pose::default()));
        }
    }
    for key in ["Pelvis_M", "Hips_M", "Pelvis", "Hips"] {
        if let Some(index) = bone(key) {
            let offset = (width.abs() * 0.32).min(0.22) * if left { 1. } else { -1. };
            return Some((
                index,
                Pose {
                    position: Vec3::X * offset,
                    ..Pose::default()
                },
            ));
        }
    }
    None
}
