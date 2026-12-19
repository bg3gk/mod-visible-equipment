#![forbid(unsafe_code)]

mod claims;
pub(crate) mod fade;
use crate::settings::{Mode, WeaponSet};
#[cfg(test)]
use crate::speech::{Track, TrackKind, speech_permits};
pub(crate) use claims::{Choice, Claims, Decision, Slot};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum View {
    #[default]
    World,
    Photo,
    Inventory,
    Editor,
    Timeline,
    Direct,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Scene {
    pub view: View,
    pub attached: bool,
    pub visible: bool,
    pub normal_armour: bool,
    pub preview_hides_weapons: bool,
    pub timeline_shows_weapons: bool,
    pub visible_native_weapon: bool,
    pub verified_speech: bool,
    pub ambient_motion: bool,
    pub template_only: bool,
    pub wardrobe_ready: bool,
    pub active_model_ready: bool,
}
impl Default for Scene {
    fn default() -> Self {
        Self {
            view: View::World,
            attached: true,
            visible: true,
            normal_armour: true,
            preview_hides_weapons: false,
            timeline_shows_weapons: false,
            visible_native_weapon: false,
            verified_speech: false,
            ambient_motion: false,
            template_only: false,
            wardrobe_ready: true,
            active_model_ready: true,
        }
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Policy {
    pub cinematic: bool,
    pub permits_weapons: bool,
    pub permits_belt: bool,
    pub can_supplement: bool,
    pub prepare_hidden: bool,
}
pub fn evaluate_scene(s: &Scene) -> Policy {
    let shown = s.attached && s.visible;
    let ready = s.wardrobe_ready && s.active_model_ready;
    let allow = shown
        && match s.view {
            View::Timeline => s.timeline_shows_weapons,
            View::Direct => s.visible_native_weapon || s.verified_speech,
            View::Photo => !s.preview_hides_weapons,
            _ => s.normal_armour,
        };
    let cinematic = matches!(s.view, View::Timeline | View::Direct);
    Policy {
        cinematic,
        permits_weapons: allow,
        permits_belt: match s.view {
            View::Direct => {
                shown && !s.template_only && !s.preview_hides_weapons && (allow || s.ambient_motion)
            }
            View::Timeline => allow && !s.template_only && !s.preview_hides_weapons,
            _ => shown && !s.preview_hides_weapons,
        },
        can_supplement: allow
            && match s.view {
                View::Direct => false,
                View::Timeline => ready && !s.template_only,
                View::Inventory | View::Editor => ready,
                _ => true,
            },
        prepare_hidden: s.view == View::Timeline
            && s.attached
            && !s.visible
            && s.timeline_shows_weapons
            && !s.preview_hides_weapons
            && !s.template_only,
    }
}
pub fn in_set(slot: usize, active: WeaponSet) -> bool {
    active == WeaponSet::Unknown || ((slot < 2) == (active == WeaponSet::Melee))
}
pub fn is_hidden(mode: Mode, cinematic: bool, active: bool) -> bool {
    match mode {
        Mode::Visible => false,
        Mode::ActiveSet => !active,
        Mode::CinematicsHidden => cinematic,
        Mode::Hidden => true,
    }
}
pub fn show_weapon(
    slot: usize,
    mode: Mode,
    active: WeaponSet,
    cinematic: bool,
    natural: bool,
    drawn: bool,
) -> bool {
    drawn || (!natural && !is_hidden(mode, cinematic, in_set(slot, active)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scene_masks() {
        let mut scene = Scene {
            view: View::Timeline,
            ..Default::default()
        };
        assert!(!evaluate_scene(&scene).permits_weapons);
        scene.timeline_shows_weapons = true;
        scene.wardrobe_ready = false;
        assert!(!evaluate_scene(&scene).can_supplement);
        scene.visible = false;
        assert!(evaluate_scene(&scene).prepare_hidden);
        assert!(!evaluate_scene(&scene).permits_belt);
        scene.attached = false;
        assert!(!evaluate_scene(&scene).prepare_hidden);
        scene.attached = true;
        scene.preview_hides_weapons = true;
        assert!(!evaluate_scene(&scene).prepare_hidden);
        scene.preview_hides_weapons = false;
        scene.view = View::Direct;
        scene.visible = true;
        assert!(!evaluate_scene(&scene).permits_weapons);
        scene.verified_speech = true;
        assert!(evaluate_scene(&scene).permits_weapons);
    }
    #[test]
    fn direct_motion_keeps_inventory_and_respects_hidden_models() {
        let mut s = Scene {
            view: View::Direct,
            ambient_motion: true,
            ..Scene::default()
        };
        let policy = evaluate_scene(&s);
        assert!(policy.permits_belt);
        assert!(!policy.permits_weapons && !policy.can_supplement);
        s.visible = false;
        assert!(!evaluate_scene(&s).permits_belt);
        s.visible = true;
        s.template_only = true;
        assert!(!evaluate_scene(&s).permits_belt);
        use TrackKind::*;
        let passive = Track {
            kind: Animation,
            ..Default::default()
        };
        assert!(crate::speech::ambient_motion(&[passive; 3]));
        assert!(!crate::speech::ambient_motion(&[Track {
            separate_role: true,
            ..passive
        }]));
        assert!(!crate::speech::ambient_motion(&[Track {
            redirected: true,
            ..passive
        }]));
        let tool = Track {
            kind: ShowVisual,
            separate_role: true,
            redirected: false,
        };
        let sheath = Track {
            kind: ShowWeapon,
            ..Default::default()
        };
        assert!(crate::speech::ambient_motion(&[passive, sheath, tool]));
        assert!(!speech_permits("", &[passive, sheath, tool]));
        for kind in [Unknown, Missing, Transform, ShowVisual, Attitude] {
            assert!(!crate::speech::ambient_motion(&[
                passive,
                Track {
                    kind,
                    ..Default::default()
                }
            ]));
        }
    }
    #[test]
    fn hands_belong_to_game() {
        for i in 0..4 {
            for mode in Mode::ALL {
                assert!(show_weapon(i, mode, WeaponSet::Melee, true, false, true));
                assert_eq!(
                    show_weapon(i, mode, WeaponSet::Melee, true, false, false),
                    mode == Mode::Visible || (mode == Mode::ActiveSet && i < 2)
                );
            }
        }
    }
}
