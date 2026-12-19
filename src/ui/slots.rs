//! One visible inventory owner and the choices presented for its four slots.
pub(crate) mod gamepad;

use super::language::labels;
use crate::settings::{Config, Mode, uuid};
type Choice = (Option<Mode>, Mode);

pub(crate) enum QuickAction {
    KeepOpen,
    Close,
    Settings,
    Choose(usize),
}

pub(crate) struct QuickMenu {
    pub current_target: bool,
    pub settings: bool,
    pub rows: [bool; 5],
}

pub(crate) fn selected(state: Option<Choice>, row: usize) -> bool {
    state.is_some_and(|(raw, _)| raw == Mode::ALL.get(row).copied())
}

pub(crate) struct Slots<'a> {
    actor: &'a str,
    epoch: u64,
    revision: u64,
    modes: Option<[Choice; 4]>,
    #[cfg(feature = "fx-trace")]
    temporary: bool,
}

impl<'a> Slots<'a> {
    pub fn capture(cfg: &Config, actor: &'a str) -> Self {
        let modes = (uuid(actor) && cfg.actors.names.contains_key(actor)).then(|| {
            let preference = cfg.settings.choice(actor);
            std::array::from_fn(|i| {
                let raw = preference.modes[i];
                (raw, raw.unwrap_or(cfg.settings.modes[i]))
            })
        });
        Self {
            actor,
            epoch: cfg.epoch,
            revision: cfg.revision,
            modes,
            #[cfg(feature = "fx-trace")]
            temporary: !cfg.personal_persistent(actor),
        }
    }

    #[cfg(feature = "fx-trace")]
    fn trace(&self, slot: usize, player: usize, source: &str, event: &str) {
        use std::sync::atomic::{AtomicU32, Ordering};
        static SAMPLES: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];
        let n = SAMPLES[player].fetch_add(1, Ordering::Relaxed);
        if n >= 48 {
            if n == 48 {
                crate::log(format!("Slot input player={player} sample limit=48"));
            }
            return;
        }
        let layout = if player == 0 {
            "keyboard"
        } else {
            "controller"
        };
        let actor = if uuid(self.actor) { self.actor } else { "-" };
        let (raw, mode) = match self.current(slot) {
            Some((raw, mode)) => (raw, Some(mode)),
            None => (None, None),
        };
        crate::log(format!(
            "Slot input event={event} layout={layout} player={player} source={source} epoch={} revision={} actor={actor} slot={slot} raw={raw:?} mode={mode:?} temporary={}",
            self.epoch, self.revision, self.temporary
        ));
    }

    pub fn current(&self, slot: usize) -> Option<Choice> {
        self.modes.as_ref()?.get(slot).copied()
    }

    pub fn target(&self, slot: usize) -> String {
        format!(
            "{}/{}/{}/{slot}/{:?}",
            self.epoch,
            self.revision,
            self.actor,
            self.current(slot)
        )
    }

    pub fn request(&self) -> (String, u64) {
        (self.actor.to_owned(), self.epoch)
    }

    pub fn controller_target(&self, slot: usize, user: &str) -> String {
        format!("{user}/{}", self.target(slot))
    }

    /// A click toggles one row, including a click on the selected row.
    /// Multiple changes during one UI pass cannot identify one action.
    pub fn quick_action(&self, slot: usize, menu: QuickMenu) -> QuickAction {
        let state = self.current(slot);
        if !menu.current_target || state.is_none() {
            return QuickAction::Close;
        }
        let mut changes = (0..menu.rows.len()).filter(|&i| menu.rows[i] != selected(state, i));
        match (menu.settings, changes.next(), changes.next()) {
            (true, None, _) => {
                #[cfg(feature = "fx-trace")]
                self.trace(slot, 0, "widget", "request");
                QuickAction::Settings
            }
            (false, Some(i), None) => QuickAction::Choose(i),
            (false, None, _) => QuickAction::KeepOpen,
            _ => QuickAction::Close,
        }
    }

    pub fn choose(&self, cfg: &mut Config, slot: usize, index: usize) -> Option<Choice> {
        if index > Mode::ALL.len() {
            return None;
        }
        let result = self.commit(cfg, slot, Mode::ALL.get(index).copied());
        #[cfg(feature = "fx-trace")]
        if result.is_some() {
            let event = if self.revision == cfg.revision {
                "confirm"
            } else {
                "commit"
            };
            Self::capture(cfg, self.actor).trace(slot, 0, "widget", event);
        }
        result
    }

    pub fn cycle(&self, cfg: &mut Config, slot: usize) -> Option<Choice> {
        self.current(slot)?;
        let mut pref = cfg.settings.choice(self.actor);
        pref.cycle(slot);
        self.commit(cfg, slot, pref.modes[slot])
    }

    fn commit(&self, cfg: &mut Config, slot: usize, mode: Option<Mode>) -> Option<Choice> {
        let (old, base) = self.current(slot)?;
        if self.epoch != cfg.epoch
            || self.revision != cfg.revision
            || !cfg.actors.names.contains_key(self.actor)
        {
            return None;
        }
        if old == mode {
            return Some((old, base));
        }
        let mut pref = cfg.settings.choice(self.actor);
        pref.modes[slot] = mode;
        if !cfg.edit_actor(self.actor, pref) {
            return None;
        }
        #[cfg(not(feature = "fx-trace"))]
        crate::log(format!(
            "Inventory control committed, slot {slot}, mode {mode:?}"
        ));
        Some((mode, mode.unwrap_or(cfg.settings.modes[slot])))
    }
}

pub(crate) fn caption(slot: usize, choice: Option<Choice>) -> String {
    let Some((raw, mode)) = choice else {
        return "…".to_owned();
    };
    let labels = labels();
    let label = labels.mode(mode);
    let slot = labels.slot(slot);
    if raw.is_some() {
        labels.line(&slot, &label)
    } else {
        labels.format(
            "inventory.inherited",
            [
                ("slot", &slot),
                ("origin", &labels.text("settings.default")),
                ("value", &label),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) const ID: &str = "10000000-0000-0000-0000-000000000000";
    pub(super) const OTHER: &str = "20000000-0000-0000-0000-000000000000";
    pub(super) fn owners() -> Config {
        let mut cfg = Config::default();
        cfg.actors.names = [(ID.to_owned(), "A".into()), (OTHER.to_owned(), "B".into())].into();
        cfg
    }

    #[test]
    fn each_slot_cycles_all_choices_without_changing_the_other_actor() {
        let mut cfg = owners();
        for slot in 0..4 {
            for row in 0..5 {
                let snapshot = Slots::capture(&cfg, ID);
                let raw = Mode::ALL.get(row).copied();
                let choice = snapshot.cycle(&mut cfg, slot).unwrap();
                assert_eq!(choice, (raw, raw.unwrap_or(cfg.settings.modes[slot])));
                assert_eq!(cfg.settings.choice(OTHER).modes, [None; 4]);
                assert!(!caption(slot, Some(choice)).is_empty());
                assert!(snapshot.cycle(&mut cfg, slot).is_none());
            }
            assert_eq!(cfg.settings.choice(ID).modes, [None; 4]);
        }
    }

    #[test]
    fn a_late_input_cannot_cross_owners_revisions_or_loads() {
        let mut cfg = owners();
        let prior = Slots::capture(&cfg, ID);
        let another = Slots::capture(&cfg, OTHER);
        assert_ne!(prior.target(0), another.target(0));
        assert_ne!(
            prior.controller_target(0, "1"),
            prior.controller_target(0, "65537")
        );
        assert!(prior.choose(&mut cfg, 0, 5).is_none());
        assert!(prior.choose(&mut cfg, 4, 1).is_none());
        cfg.actors.names.remove(ID);
        assert!(prior.choose(&mut cfg, 0, 1).is_none());
        cfg.actors.names.insert(ID.into(), "A".into());
        let snapshot = Slots::capture(&cfg, ID);
        cfg.revision += 1;
        assert!(snapshot.choose(&mut cfg, 0, 1).is_none());
        let snapshot = Slots::capture(&cfg, ID);
        cfg.epoch += 1;
        assert!(snapshot.cycle(&mut cfg, 0).is_none());
        let snapshot = Slots::capture(&cfg, ID);
        assert_eq!(
            snapshot.choose(&mut cfg, 0, 0),
            Some((Some(Mode::Visible), Mode::Visible))
        );
        assert_eq!(cfg.settings.choice(ID).modes[0], Some(Mode::Visible));
        assert_eq!(cfg.settings.choice(OTHER).modes[0], None);
    }
    #[test]
    fn a_quick_choice_requires_one_unambiguous_click_on_the_current_actor() {
        let cfg = owners();
        let slots = Slots::capture(&cfg, ID);
        let current = [false, false, false, false, true];
        let first = [true, false, false, false, true];
        let pick = |current_target, settings, rows| {
            slots.quick_action(
                0,
                QuickMenu {
                    current_target,
                    settings,
                    rows,
                },
            )
        };
        assert!(matches!(pick(true, false, current), QuickAction::KeepOpen));
        assert!(matches!(pick(true, false, first), QuickAction::Choose(0)));
        assert!(matches!(
            pick(true, false, [false; 5]),
            QuickAction::Choose(4)
        ));
        assert!(matches!(pick(true, true, current), QuickAction::Settings));
        assert!(matches!(pick(false, true, current), QuickAction::Close));
        assert!(matches!(pick(true, true, first), QuickAction::Close));
        assert!(matches!(
            pick(true, false, [true, true, false, false, true]),
            QuickAction::Close
        ));
    }
}
