//! Input belongs to one focused row of one visible controller panel.
//! The HUD's preferred hotbar layout supplies no evidence of focus.
use super::{Choice, Config, Slots};
use crate::ui::Navigation;

pub(crate) const ACCEPT: u8 = 1;
pub(crate) const UP: u8 = 2;
pub(crate) const DOWN: u8 = 4;

#[derive(Default, Clone, Copy)]
pub(crate) struct Device {
    pub(crate) instance: i32,
    pub(crate) player: i32,
    pub(crate) buttons: u8,
}

#[derive(Default)]
pub(crate) struct Sample {
    devices: [Option<i32>; 2],
    buttons: [u8; 2],
}

pub(crate) fn assign(devices: &[Device], split: bool) -> Option<Sample> {
    let mut sample = Sample::default();
    for (i, device) in devices.iter().enumerate() {
        let index = if devices.len() == 1 && !split {
            0
        } else if device.player < 0 {
            i
        } else {
            device.player as usize
        };
        if device.instance < 0
            || sample.devices.contains(&Some(device.instance))
            || (split && devices.len() == 1 && device.player < 0)
            || sample
                .devices
                .get_mut(index)?
                .replace(device.instance)
                .is_some()
        {
            return None;
        }
        sample.buttons[index] = device.buttons;
    }
    Some(sample)
}

fn player(user: &str) -> Option<usize> {
    if !user.as_bytes().iter().all(u8::is_ascii_digit) {
        return None;
    }
    match user.parse::<u32>().ok()? & 0xffff {
        1 => Some(0),
        2 => Some(1),
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct Edges {
    last: Sample,
    rising: [u8; 2],
    toggled: [bool; 2],
    allow_toggle: [bool; 2],
    #[cfg(feature = "fx-trace")]
    focus: [Option<Focus>; 2],
}

#[cfg(feature = "fx-trace")]
struct Focus {
    user: String,
    actor: String,
    epoch: u64,
    slot: usize,
    seen: bool,
}

impl Edges {
    pub fn apply(&mut self, next: Sample) {
        for player in 0..2 {
            #[cfg(feature = "fx-trace")]
            if let Some(prior) = &mut self.focus[player]
                && !std::mem::take(&mut prior.seen)
            {
                self.focus[player] = None;
            }
            let stable = self.last.devices[player] == next.devices[player];
            let pressed = next.buttons[player];
            let previous = self.last.buttons[player];
            self.rising[player] = if stable && pressed.count_ones() == 1 {
                pressed & !previous
            } else {
                0
            };
            // A Noesis toggle can arrive after the physical press. Allow it
            // independently only on a quiet controller or a UI-only sample.
            self.allow_toggle[player] =
                stable && pressed == 0 && previous == 0 && !self.toggled[player];
            self.toggled[player] = false;
        }
        self.last = next;
    }
    #[cfg(feature = "fx-trace")]
    fn observe_focus(&mut self, p: usize, slots: &Slots<'_>, row: &Row<'_>) {
        if let Some(old) = &mut self.focus[p]
            && old.user == row.user
            && old.actor == slots.actor
            && old.epoch == slots.epoch
            && old.slot == row.slot
        {
            old.seen = true;
            return;
        }
        self.focus[p] = Some(Focus {
            user: row.user.to_owned(),
            actor: slots.actor.to_owned(),
            epoch: slots.epoch,
            slot: row.slot,
            seen: true,
        });
        slots.trace(row.slot, p + 1, "widget", "focus");
    }
    pub fn navigation(&mut self, user: &str) -> Option<Navigation> {
        match std::mem::take(&mut self.rising[player(user)?]) {
            ACCEPT => Some(Navigation::Accept),
            UP => Some(Navigation::Up),
            DOWN => Some(Navigation::Down),
            _ => None,
        }
    }
}

pub(crate) struct Row<'a> {
    pub user: &'a str,
    pub slot: usize,
    pub focused: bool,
    pub visible: bool,
    pub same_target: bool,
    pub toggled: bool,
}

struct Request {
    actor: String,
    epoch: u64,
    revision: u64,
    slot: usize,
    #[cfg(feature = "fx-trace")]
    source: &'static str,
    #[cfg(feature = "fx-trace")]
    player: usize,
}
pub(crate) enum Action {
    Cycle { slot: usize, choice: Choice },
    Settings(String, u64),
}

#[derive(Default)]
pub(crate) struct PanelInput {
    focused: [bool; 2],
    requests: [Option<Request>; 2],
}
impl PanelInput {
    pub fn observe(&mut self, edges: &mut Edges, slots: &Slots<'_>, row: Row<'_>) -> Option<usize> {
        let p = player(row.user)?;
        if !row.visible || !row.focused {
            return None;
        }
        if std::mem::replace(&mut self.focused[p], true) {
            // Two controls claiming the same user's focus are ambiguous,
            // including during a page rebuild.
            self.requests[p] = None;
            return None;
        }
        #[cfg(feature = "fx-trace")]
        edges.observe_focus(p, slots, &row);
        edges.toggled[p] = row.toggled;
        let edge = edges.navigation(row.user) == Some(Navigation::Accept);
        let pressed = edge || row.toggled && edges.allow_toggle[p];
        if !row.same_target
            || !pressed
            || row.slot > 4
            || slots.modes.is_none() && (row.slot != 4 || !slots.actor.is_empty())
        {
            return None;
        }
        self.requests[p] = Some(Request {
            actor: slots.actor.to_owned(),
            epoch: slots.epoch,
            revision: slots.revision,
            slot: row.slot,
            #[cfg(feature = "fx-trace")]
            source: match (edge, row.toggled) {
                (true, true) => "sdl+widget",
                (true, false) => "sdl",
                _ => "widget",
            },
            #[cfg(feature = "fx-trace")]
            player: p + 1,
        });
        Some(p)
    }

    pub fn pending(&self) -> bool {
        self.requests.iter().any(Option::is_some)
    }

    /// Validate both players against the same presentation before editing.
    /// The first edit increments a shared revision even for another actor.
    pub fn apply(self, cfg: &mut Config) -> [Option<Action>; 2] {
        let ready = self.requests.map(|request| {
            request.filter(|r| {
                r.epoch == cfg.epoch
                    && r.revision == cfg.revision
                    && (r.actor.is_empty() || cfg.actors.names.contains_key(&r.actor))
            })
        });
        if let [Some(a), Some(b)] = &ready
            && a.slot == b.slot
            && (a.actor == b.actor || a.slot == 4)
        {
            return [None, None];
        }
        ready.map(|request| {
            let request = request?;
            let Request {
                actor, epoch, slot, ..
            } = request;
            if slot == 4 {
                #[cfg(feature = "fx-trace")]
                Slots::capture(cfg, &actor).trace(slot, request.player, request.source, "request");
                Some(Action::Settings(actor, epoch))
            } else {
                let choice = Slots::capture(cfg, &actor).cycle(cfg, slot)?;
                #[cfg(feature = "fx-trace")]
                Slots::capture(cfg, &actor).trace(slot, request.player, request.source, "commit");
                Some(Action::Cycle { slot, choice })
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{ID as FIRST, OTHER as SECOND, owners};
    use super::*;
    use crate::settings::Mode;
    fn row(user: &str, slot: usize) -> Row<'_> {
        Row {
            user,
            slot,
            visible: true,
            focused: true,
            same_target: true,
            toggled: true,
        }
    }
    fn sample(down: u8, id: i32) -> Sample {
        Sample {
            devices: [Some(id), Some(88)],
            buttons: [down, 0],
        }
    }
    #[test]
    fn two_focused_players_can_commit_against_one_presentation() {
        let mut cfg = owners();
        let mut edges = Edges::default();
        edges.apply(sample(0, 77));
        edges.apply(Sample {
            devices: [Some(77), Some(88)],
            buttons: [ACCEPT, ACCEPT],
        });
        let mut input = PanelInput::default();
        // The second player can precede the first in the visual tree.
        assert_eq!(
            input.observe(&mut edges, &Slots::capture(&cfg, SECOND), row("65538", 2)),
            Some(1)
        );
        assert_eq!(
            input.observe(&mut edges, &Slots::capture(&cfg, FIRST), row("65537", 2)),
            Some(0)
        );
        let applied = input.apply(&mut cfg);
        assert!(
            applied
                .iter()
                .all(|a| matches!(a, Some(Action::Cycle { slot: 2, .. })))
        );
        for id in [FIRST, SECOND] {
            assert_eq!(
                cfg.settings.choice(id).modes,
                [None, None, Some(Mode::Visible), None]
            );
        }
    }
    #[test]
    fn held_accept_and_repeated_widget_toggles_emit_one_action() {
        let mut cfg = owners();
        let mut edges = Edges::default();
        edges.apply(sample(0, 7));
        let mut presses = 0;
        for (down, id, toggled) in [
            (ACCEPT, 7, true),
            (ACCEPT, 7, true),
            (ACCEPT, 7, false),
            (0, 7, true),
            (ACCEPT, 11, true),
            (ACCEPT, 11, true),
            (0, 11, false),
        ] {
            edges.apply(sample(down, id));
            let mut input = PanelInput::default();
            input.observe(
                &mut edges,
                &Slots::capture(&cfg, FIRST),
                Row {
                    toggled,
                    ..row("1", 0)
                },
            );
            presses += usize::from(input.apply(&mut cfg)[0].is_some());
        }
        assert_eq!(presses, 1);
        assert_eq!(cfg.settings.choice(FIRST).modes[0], Some(Mode::Visible));
        edges.apply(sample(ACCEPT, 11));
        let mut input = PanelInput::default();
        input.observe(
            &mut edges,
            &Slots::capture(&cfg, FIRST),
            Row {
                toggled: false,
                ..row("1", 0)
            },
        );
        assert!(input.apply(&mut cfg)[0].is_some());
    }
    #[test]
    fn native_only_clicks_need_one_visible_focused_target_and_current_epoch() {
        let mut cfg = owners();
        for blocked in [
            Row {
                focused: false,
                ..row("1", 0)
            },
            Row {
                visible: false,
                ..row("1", 0)
            },
            Row {
                same_target: false,
                ..row("1", 0)
            },
            row("", 1),
            row("3", 2),
            row("65537", 5),
        ] {
            let mut input = PanelInput::default();
            let mut edges = Edges::default();
            edges.apply(Sample::default());
            assert!(
                input
                    .observe(&mut edges, &Slots::capture(&cfg, FIRST), blocked)
                    .is_none()
            );
            assert!(!input.pending());
        }
        let mut edges = Edges::default();
        edges.apply(Sample::default());
        let mut input = PanelInput::default();
        assert_eq!(
            input.observe(&mut edges, &Slots::capture(&cfg, FIRST), row("1", 0)),
            Some(0)
        );
        assert!(
            input
                .observe(&mut edges, &Slots::capture(&cfg, SECOND), row("65537", 2))
                .is_none()
        );
        assert!(!input.pending());
        assert_eq!(
            input.observe(&mut edges, &Slots::capture(&cfg, SECOND), row("2", 2)),
            Some(1)
        );
        cfg.epoch += 1;
        assert!(input.apply(&mut cfg).iter().all(Option::is_none));
        assert_eq!(cfg.settings.choice(SECOND).modes, [None; 4]);
    }
    #[test]
    fn a_single_settings_menu_cannot_inherit_another_players_focus() {
        let mut cfg = owners();
        let mut edges = Edges::default();
        edges.apply(Sample::default());
        let mut input = PanelInput::default();
        input.observe(&mut edges, &Slots::capture(&cfg, FIRST), row("1", 4));
        input.observe(&mut edges, &Slots::capture(&cfg, SECOND), row("2", 4));
        assert!(input.apply(&mut cfg).iter().all(Option::is_none));
        edges.apply(Sample::default());
        let mut input = PanelInput::default();
        input.observe(&mut edges, &Slots::capture(&cfg, SECOND), row("2", 4));
        assert!(!input.pending());
        edges.apply(Sample::default());
        edges.apply(Sample::default());
        let mut input = PanelInput::default();
        input.observe(&mut edges, &Slots::capture(&cfg, SECOND), row("2", 4));
        assert!(
            matches!(&input.apply(&mut cfg)[1],Some(Action::Settings(actor,epoch)) if actor==SECOND && *epoch==cfg.epoch)
        );
    }

    #[test]
    fn hold_and_reconnect() {
        let mut pad = Edges::default();
        let sample = |down, instance| {
            assign(
                &[Device {
                    instance,
                    player: 3,
                    buttons: if down { ACCEPT } else { 0 },
                }],
                false,
            )
            .unwrap()
        };
        pad.apply(sample(true, 4));
        assert_eq!(pad.navigation("1"), None);
        pad.apply(sample(false, 4));
        pad.apply(sample(true, 4));
        assert_eq!(pad.navigation("65537"), Some(Navigation::Accept));
        assert_eq!(pad.navigation("1"), None);
        pad.apply(sample(true, 4));
        assert_eq!(pad.navigation("1"), None);
        pad.apply(sample(false, 4));
        pad.apply(sample(true, 7));
        assert_eq!(pad.navigation("1"), None);
    }
    #[test]
    fn independent_players() {
        let a = Device {
            instance: 11,
            player: 1,
            buttons: ACCEPT,
        };
        let b = Device {
            instance: 17,
            player: 0,
            buttons: 0,
        };
        assert!(assign(&[a, a], true).is_none());
        assert!(
            assign(
                &[
                    a,
                    Device {
                        instance: a.instance,
                        ..b
                    }
                ],
                true
            )
            .is_none()
        );
        assert!(assign(&[Device { player: -1, ..b }], true).is_none());
        assert!(assign(&[a, b, b], true).is_none());
        let mut pad = Edges::default();
        pad.apply(assign(&[Device { buttons: 0, ..a }, b], true).unwrap());
        pad.apply(assign(&[a, b], true).unwrap());
        assert_eq!(pad.navigation("1"), None);
        assert_eq!(pad.navigation("3"), None);
        assert_eq!(pad.navigation("65538"), Some(Navigation::Accept));
    }

    #[test]
    fn dpad_edges_follow_owners_and_reject_repeats_chords_and_reconnections() {
        let mut pad = Edges::default();
        let sample = |left, right, instance| Sample {
            devices: [Some(instance), Some(54)],
            buttons: [left, right],
        };
        pad.apply(sample(0, 0, 43));
        pad.apply(sample(DOWN, UP, 43));
        assert_eq!(pad.navigation("65538"), Some(Navigation::Up));
        assert_eq!(pad.navigation("1"), Some(Navigation::Down));
        assert_eq!(pad.navigation("1"), None);
        pad.apply(sample(DOWN, ACCEPT | DOWN, 43));
        assert_eq!(pad.navigation("1"), None);
        assert_eq!(pad.navigation("2"), None);
        pad.apply(sample(UP, ACCEPT, 44));
        assert_eq!(pad.navigation("1"), None);
        assert_eq!(pad.navigation("2"), None);
        pad.apply(sample(0, 0, 44));
        pad.apply(sample(ACCEPT, 0, 44));
        assert_eq!(pad.navigation("65537"), Some(Navigation::Accept));
    }
}
