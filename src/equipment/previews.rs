//! Decisions for a displayed copy. The provider resolves the owner, attached
//! models and native playback state before applying any changes.
pub(crate) mod cast;
pub(crate) mod copies;
pub(crate) mod visibility;
use crate::{
    engine::Transform,
    runtime::Subject,
    settings::WeaponSet,
    visibility::{Choice, Scene, View, evaluate_scene, in_set},
};
use glam::Mat4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Parts {
    None,
    Sheathed,
    All,
}
impl Parts {
    pub fn accepts(self, sheathed: bool) -> bool {
        self == Self::All || self == Self::Sheathed && sheathed
    }
}

pub(crate) fn force_hide(actor: &Subject) -> bool {
    actor.natural || actor.scene.view == View::Timeline && !actor.scene.timeline_shows_weapons
}
pub(crate) fn mask(actor: &Subject, choice: Choice) -> Parts {
    if force_hide(actor) {
        Parts::All
    } else if choice == Choice::Hide {
        Parts::Sheathed
    } else {
        Parts::None
    }
}

pub(crate) fn copies(actor: &Subject, choices: [Choice; 4], missing: [bool; 4]) -> [Parts; 4] {
    std::array::from_fn(|i| copy(actor, i, choices[i], missing[i]))
}

fn copy(actor: &Subject, slot: usize, choice: Choice, missing: bool) -> Parts {
    if actor.natural || !actor.scene.attached || choice != Choice::Show {
        return Parts::None;
    }
    let active = in_set(slot, actor.active);
    match actor.scene.view {
        View::Editor => Parts::All,
        View::Timeline if missing => Parts::Sheathed,
        View::Inventory
            if !active && actor.scene.normal_armour && !actor.scene.preview_hides_weapons =>
        {
            Parts::Sheathed
        }
        _ => Parts::None,
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Slot {
    pub equipped: bool,
    pub present: bool,
    pub matching_request: bool,
}

pub(crate) fn supplement(actor: &mut Subject, slots: [Slot; 4], choices: [Choice; 4]) -> [bool; 4] {
    if actor.scene.view != View::Timeline
        || actor.active == WeaponSet::Unknown
        || actor.scene.template_only
        || force_hide(actor)
    {
        return [false; 4];
    }
    let mut armed = false;
    let mut ready = false;
    let mut missing = [false; 4];
    for (i, s) in slots.into_iter().enumerate() {
        if !s.equipped {
            continue;
        }
        if in_set(i, actor.active) {
            armed = true;
            ready |= s.present;
        } else {
            missing[i] = !s.present && s.matching_request && choices[i] == Choice::Show;
        }
    }
    actor.scene.active_model_ready = !armed || ready;
    if evaluate_scene(&actor.scene).can_supplement {
        missing
    } else {
        [false; 4]
    }
}

/// Native playback can span a camera cut. Keep a previously displayed
/// role on the cut itself, but do not transfer its model to a replacement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Wardrobe {
    Dress,
    Retain,
    Release,
}

pub(crate) struct Role {
    pub invalidate: bool,
    pub shown: bool,
    pub wardrobe: Wardrobe,
}

pub(crate) fn role(scene: &mut Scene, cut: bool, changed: bool, presented: bool) -> Role {
    let enabled = scene.timeline_shows_weapons;
    let invalidate = changed || !scene.attached;
    if cut && enabled && (changed || !presented) {
        scene.visible = false;
    }
    let shown = enabled && scene.visible && scene.attached;
    let wardrobe = if shown && cut {
        Wardrobe::Retain
    } else if scene.attached && scene.visible {
        Wardrobe::Dress
    } else {
        Wardrobe::Release
    };
    Role {
        invalidate,
        shown,
        wardrobe,
    }
}

pub(crate) struct Tracks {
    pub permitted: bool,
    pub motion: bool,
}

/// A world actor can still be rendered while its animation enters or
/// leaves a timeline. Ambient motion is separate from verified speech.
pub(crate) fn direct(
    scene: &mut Scene,
    rig_visible: bool,
    native_weapon: impl FnOnce() -> bool,
    tracks: impl FnOnce() -> Option<Tracks>,
) {
    scene.verified_speech = false;
    scene.ambient_motion = false;
    scene.visible_native_weapon = scene.visible && scene.attached && native_weapon();
    if scene.attached
        && !scene.visible_native_weapon
        && let Some(tracks) = tracks()
    {
        scene.verified_speech = scene.visible && tracks.permitted;
        scene.ambient_motion = tracks.motion;
        if tracks.motion {
            scene.visible = rig_visible;
        }
    }
}

pub(crate) fn reserved(hidden: Option<bool>, attached: impl FnOnce() -> bool) -> bool {
    hidden != Some(false) || attached()
}

pub(crate) fn relative(from: Mat4, to: Mat4, part: Mat4) -> Option<Transform> {
    let determinant = from.determinant();
    if !determinant.is_finite() || determinant.abs() < 1e-8 {
        return None;
    }
    let result = to * from.inverse() * part;
    if !result.is_finite() || result.determinant().abs() < 1e-12 {
        return None;
    }
    let (scale, q, position) = result.to_scale_rotation_translation();
    if !q.is_finite() || q.length_squared() < 1e-8 || !position.is_finite() || !scale.is_finite() {
        return None;
    }
    Some(Transform {
        scale,
        q: q.normalize(),
        position,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;
    #[test]
    fn inactive_inventory_items_need_a_sheath_and_the_original_view() {
        let mut actor = Subject {
            active: WeaponSet::Melee,
            scene: Scene {
                view: View::Inventory,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(copy(&actor, 0, Choice::Show, false), Parts::None);
        assert!(!copy(&actor, 2, Choice::Show, false).accepts(false));
        assert!(copy(&actor, 2, Choice::Show, false).accepts(true));
        actor.active = WeaponSet::Unknown;
        assert_eq!(copy(&actor, 2, Choice::Show, false), Parts::None);
        actor.active = WeaponSet::Melee;
        actor.scene.normal_armour = false;
        assert_eq!(copy(&actor, 2, Choice::Show, false), Parts::None);
        actor.scene.normal_armour = true;
        actor.scene.preview_hides_weapons = true;
        assert_eq!(copy(&actor, 2, Choice::Show, false), Parts::None);
        actor.scene.preview_hides_weapons = false;
        actor.scene.view = View::Editor;
        assert!(copy(&actor, 0, Choice::Show, false).accepts(false));
        for choice in [Choice::Hide, Choice::Release] {
            assert_eq!(copy(&actor, 0, choice, false), Parts::None);
        }
        assert_eq!(mask(&actor, Choice::Release), Parts::None);
        assert!(mask(&actor, Choice::Hide).accepts(true));
        assert!(!mask(&actor, Choice::Hide).accepts(false));
        actor.scene.view = View::Photo;
        assert_eq!(copy(&actor, 2, Choice::Show, false), Parts::None);
    }
    #[test]
    fn timeline_requires_a_matching_request_and_active_wardrobe() {
        let mut actor = Subject {
            active: WeaponSet::Melee,
            scene: Scene {
                view: View::Timeline,
                timeline_shows_weapons: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut choices = [Choice::Show; 4];
        let mut slots = [Slot {
            equipped: true,
            matching_request: true,
            present: false,
        }; 4];
        assert_eq!(supplement(&mut actor, slots, choices), [false; 4]);
        slots[0].present = true;
        assert_eq!(
            supplement(&mut actor, slots, choices),
            [false, false, true, true]
        );
        slots[3].matching_request = false;
        assert_eq!(
            supplement(&mut actor, slots, choices),
            [false, false, true, false]
        );
        choices[2] = Choice::Hide;
        assert_eq!(supplement(&mut actor, slots, choices), [false; 4]);
        choices[2] = Choice::Release;
        assert_eq!(supplement(&mut actor, slots, choices), [false; 4]);
        choices[2] = Choice::Show;
        actor.scene.timeline_shows_weapons = false;
        assert_eq!(mask(&actor, Choice::Release), Parts::All);
        assert_eq!(supplement(&mut actor, slots, choices), [false; 4]);
        actor.scene.timeline_shows_weapons = true;
        actor.scene.template_only = true;
        assert_eq!(supplement(&mut actor, slots, choices), [false; 4]);
        actor.scene.template_only = false;
        actor.scene.view = View::Inventory;
        assert_eq!(supplement(&mut actor, slots, choices), [false; 4]);
    }
    #[test]
    fn editor_pose_uses_the_destination_rig() {
        let src = Mat4::from_translation(Vec3::X);
        let dst = Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let item = Mat4::from_translation(2. * Vec3::X);
        let pose = relative(src, dst, item).unwrap();
        assert!(pose.position.abs_diff_eq(Vec3::Y, 1e-5));
        assert!(relative(Mat4::ZERO, dst, item).is_none());
    }

    #[test]
    fn cuts_preserve_only_a_matching_presented_role() {
        for bits in 0u8..64 {
            let mut scene = Scene {
                visible: bits & 1 != 0,
                attached: bits & 2 != 0,
                timeline_shows_weapons: bits & 4 != 0,
                view: View::Timeline,
                ..Default::default()
            };
            let previous = scene;
            let (cut, changed, shown) = (bits & 8 != 0, bits & 16 != 0, bits & 32 != 0);
            let update = role(&mut scene, cut, changed, shown);
            let enabled = previous.timeline_shows_weapons;
            let visible = previous.visible && !(cut && enabled && (changed || !shown));
            assert_eq!(scene.visible, visible);
            assert_eq!(update.invalidate, changed || !previous.attached);
            assert_eq!(update.shown, visible && previous.attached && enabled);
            assert_eq!(
                update.wardrobe == Wardrobe::Dress,
                previous.attached && visible && (!cut || !enabled)
            );
            assert_eq!(update.wardrobe == Wardrobe::Retain, cut && update.shown);
        }
    }

    #[test]
    fn direct_playback_keeps_ambient_motion_distinct_from_speech() {
        let mut scene = Scene {
            view: View::Direct,
            ..Default::default()
        };
        direct(
            &mut scene,
            true,
            || true,
            || panic!("visible native weapon"),
        );
        assert!(scene.visible_native_weapon && !scene.verified_speech);
        scene.visible = false;
        direct(
            &mut scene,
            true,
            || panic!("outside playback"),
            || {
                Some(Tracks {
                    permitted: true,
                    motion: true,
                })
            },
        );
        assert!(scene.visible && scene.ambient_motion && !scene.verified_speech);
        direct(
            &mut scene,
            true,
            || false,
            || {
                Some(Tracks {
                    permitted: true,
                    motion: false,
                })
            },
        );
        assert!(scene.verified_speech && !scene.ambient_motion);
        scene.attached = false;
        direct(
            &mut scene,
            true,
            || panic!("detached"),
            || panic!("detached"),
        );
        assert!(!scene.visible_native_weapon && !scene.verified_speech && !scene.ambient_motion);
    }

    #[test]
    fn a_missing_timeline_bow_is_sheathed_only_until_the_choice_changes() {
        let mut actor = Subject {
            active: WeaponSet::Melee,
            scene: Scene {
                view: View::Timeline,
                timeline_shows_weapons: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut slots = [Slot::default(); 4];
        slots[0] = Slot {
            equipped: true,
            present: true,
            matching_request: true,
        };
        slots[2] = Slot {
            equipped: true,
            present: false,
            matching_request: true,
        };
        let mut choices = [Choice::Show; 4];
        for choice in [
            Choice::Release,
            Choice::Hide,
            Choice::Show,
            Choice::Release,
            Choice::Show,
            Choice::Hide,
            Choice::Release,
        ] {
            choices[2] = choice;
            let missing = supplement(&mut actor, slots, choices);
            let selected = copies(&actor, choices, missing);
            assert_eq!(selected[0], Parts::None);
            assert_eq!(selected[2].accepts(true), choice == Choice::Show);
            assert!(!selected[2].accepts(false));
        }
        for (hidden, attached, blocked) in [
            (None, false, true),
            (Some(true), false, true),
            (Some(false), true, true),
            (Some(false), false, false),
        ] {
            assert_eq!(reserved(hidden, || attached), blocked);
        }
    }
}
