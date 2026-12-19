//! Character selection, menu navigation and edits use only copied input.
use super::{
    NavigationInput,
    language::{Labels, labels},
};
use crate::settings::{Config, Preference};

#[derive(Default)]
pub(crate) struct Sheet {
    selected: String,
    roster: Vec<String>,
    roster_version: (u64, u64),
    page: usize,
    general: bool,
    others: bool,
    confirm: Option<usize>,
    cursor: Option<usize>,
    error: bool,
    pub(crate) epoch: u64,
    revision: u64,
    pub(crate) open: bool,
}

const PAGE: usize = 6;

#[derive(Default)]
pub(crate) struct Input {
    pub controller: bool,
    pub click: Option<usize>,
    pub multiple: bool,
    pub navigation: NavigationInput,
}
pub(crate) struct Presentation {
    pub status: String,
    pub rows: [String; 10],
    pub cursor: Option<usize>,
    #[cfg(feature = "fx-trace")]
    pub trace: Trace,
}

#[cfg(feature = "fx-trace")]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Trace {
    pub revision: u64,
    pub scope: &'static str,
    pub actor: String,
    pub cursor: Option<usize>,
    pub confirm: Option<usize>,
    pub raw: Preference,
    pub effective: crate::settings::Modes,
    pub belt: bool,
    pub motion: bool,
    pub temporary: bool,
    pub conflict: bool,
    pub error: bool,
}

impl Sheet {
    fn roster(cfg: &Config, others: bool) -> Vec<String> {
        cfg.roster(others)
    }
    pub(crate) fn begin(&mut self, cfg: &Config, actor: String) {
        let selected = if cfg.actors.names.contains_key(&actor) {
            actor
        } else {
            String::new()
        };
        *self = Self {
            general: !cfg.has_actors(),
            others: !selected.is_empty() && !cfg.actors.party.contains(&selected),
            roster: Self::roster(cfg, false),
            selected,
            epoch: cfg.epoch,
            revision: cfg.revision,
            open: true,
            ..Default::default()
        };
    }

    pub(crate) fn match_actor(
        &mut self,
        cfg: &Config,
        player: Option<String>,
        page: Option<String>,
    ) {
        self.selected = match (player, page) {
            (Some(a), Some(b)) if a != b => None,
            (Some(value), _) | (_, Some(value)) => Some(value),
            _ => None,
        }
        .filter(|id| cfg.actors.names.contains_key(id))
        .unwrap_or_default();
        self.general = !cfg.has_actors();
        self.others = !self.selected.is_empty() && !cfg.actors.party.contains(&self.selected);
        self.roster = Self::roster(cfg, self.others);
    }

    fn refresh_revision(&mut self, revision: u64) {
        if self.revision != revision {
            self.confirm = None;
            self.revision = revision;
        }
    }

    fn stale_actor(&self, cfg: &Config) -> bool {
        !self.general && !self.selected.is_empty() && !cfg.known(&self.selected)
    }

    fn navigate(&mut self, cfg: &Config, action: NavigationInput) -> Option<usize> {
        if self.revision != cfg.revision || self.stale_actor(cfg) || self.epoch != cfg.epoch {
            return None;
        }
        if let Some(steps) = action.steps {
            let rows = self.lines(cfg, labels()).1;
            let mut enabled = [0; 10];
            let mut count = 0;
            for (index, row) in rows.iter().enumerate() {
                if !row.is_empty() {
                    enabled[count] = index;
                    count += 1;
                }
            }
            let enabled = &enabled[..count];
            let start = enabled
                .iter()
                .position(|&i| i == self.cursor.unwrap_or(0))?;
            let offset = steps.rem_euclid(count as i32) as usize;
            self.cursor = Some(enabled[(start + offset) % count]);
            self.confirm = None;
        }
        self.cursor.filter(|_| action.accept)
    }

    fn click(&mut self, cfg: &mut Config, row: usize) {
        if !self.open
            || self.epoch != cfg.epoch
            || self.revision != cfg.revision
            || self.stale_actor(cfg)
        {
            self.open = false;
            return;
        }
        self.error = false;
        let confirmed = self.confirm.take() == Some(row);
        let id = self.selected.as_str();
        let mut pref = cfg.settings.choice(id);
        let ok = match (self.general, row) {
            (_, 9) => {
                self.open = false;
                true
            }
            (_, 0) => {
                self.selected.clear();
                self.general = !self.general || !cfg.has_actors();
                self.roster = Self::roster(cfg, self.others);
                self.page = 0;
                true
            }
            (false, 1..=8) if id.is_empty() => {
                if row == 1 {
                    self.others = !self.others;
                    self.page = 0;
                    self.roster = Self::roster(cfg, self.others);
                } else if row == 8 {
                    self.page = (self.page + 1) % self.roster.len().div_ceil(PAGE).max(1);
                } else if let Some(candidate) = self.roster.get(self.page * PAGE + row - 2) {
                    if self.roster == Self::roster(cfg, self.others) {
                        self.selected.clone_from(candidate);
                    } else {
                        self.open = false;
                    }
                }
                true
            }
            (false, 1) => {
                self.selected.clear();
                self.roster = Self::roster(cfg, self.others);
                true
            }
            (false, 2..=5) => {
                pref.cycle(row - 2);
                cfg.edit_actor(id, pref)
            }
            (false, 6) => {
                pref.belt = match pref.belt {
                    None => Some(true),
                    Some(true) => Some(false),
                    Some(false) => None,
                };
                cfg.edit_actor(id, pref)
            }
            (true, 1..=6) => {
                match row {
                    1 => cfg.settings.belt = !cfg.settings.belt,
                    2 => cfg.settings.motion = !cfg.settings.motion,
                    _ => cfg.settings.modes[row - 3] = cfg.settings.modes[row - 3].next(),
                }
                cfg.changed();
                true
            }
            (_, 7 | 8) if !confirmed => {
                self.confirm = Some(row);
                true
            }
            (false, 7) => cfg.edit_actor(id, Preference::default()),
            (false, 8) => {
                cfg.reset_campaign();
                true
            }
            (true, 7) => {
                cfg.reset_defaults();
                true
            }
            (true, 8) => {
                cfg.reset_all();
                true
            }
            _ => false,
        };
        self.error = !ok;
        self.refresh_revision(cfg.revision);
    }

    fn lines(&self, cfg: &Config, l: Labels) -> (String, [String; 10]) {
        let tab = |general| {
            l.text(if general {
                "settings.general"
            } else {
                "settings.characters"
            })
        };
        let group = |others| {
            l.text(if others {
                "settings.others"
            } else {
                "settings.party"
            })
        };
        let default = || l.text("settings.default");
        let mut rows: [String; 10] = Default::default();
        rows[0] = format!("{}    ›    {}", tab(self.general), tab(!self.general));
        rows[9] = l.text("settings.close");
        let origin = if self.general {
            rows[1] = l.line(&l.text("belt.title"), &l.toggle(cfg.settings.belt));
            rows[2] = l.line(&l.text("motion.title"), &l.toggle(cfg.settings.motion));
            for (slot, mode) in cfg.settings.modes.iter().enumerate() {
                rows[3 + slot] = l.line(&l.slot(slot), &l.mode(*mode));
            }
            rows[7] = l.text("reset.profile");
            rows[8] = l.text("reset.all");
            l.text("settings.profile")
        } else if self.selected.is_empty() {
            rows[1] = format!("{}    ›    {}", group(self.others), group(!self.others));
            for (i, id) in self
                .roster
                .iter()
                .skip(self.page * PAGE)
                .take(PAGE)
                .enumerate()
            {
                {
                    let character = l.text("settings.character");
                    let name = cfg
                        .actors
                        .names
                        .get(id)
                        .map_or(character.as_str(), String::as_str);
                    let mark = if cfg.settings.choice(id) == Preference::default() {
                        ""
                    } else {
                        "  •"
                    };
                    rows[i + 2] = if name == &id[..8] {
                        format!("{}{mark}", l.line(&character, name))
                    } else {
                        format!("{}{mark}", l.line(name, &id[..8]))
                    };
                }
            }
            if self.roster.len() > PAGE {
                rows[8] = format!(
                    "{} / {}  ›",
                    self.page + 1,
                    self.roster.len().div_ceil(PAGE)
                );
            }
            tab(false)
        } else {
            let id = &self.selected;
            let pref = cfg.settings.choice(id);
            let name = cfg.actors.names.get(id).map_or(&id[..8], String::as_str);
            rows[1] = format!("‹  {}", l.line(&l.text("settings.character"), name));
            for (slot, mode) in pref.modes.iter().enumerate() {
                rows[2 + slot] = l.line(&l.slot(slot), &mode.map_or_else(default, |m| l.mode(m)));
            }
            rows[6] = l.line(
                &l.text("belt.title"),
                &pref.belt.map_or_else(default, |b| l.toggle(b)),
            );
            rows[7] = l.text("reset.character");
            rows[8] = l.text("reset.campaign");
            if pref == Preference::default() {
                default()
            } else {
                l.text("settings.custom")
            }
        };
        if let Some(n) = self.confirm {
            rows[n] = l.format("reset.confirm", [("action", &rows[n])]);
        }
        if let Some(i) = self.cursor
            && !rows[i].is_empty()
        {
            rows[i].insert_str(0, "›  ")
        }
        let status = if self.error {
            l.text("settings.error")
        } else {
            origin
        };
        let mut label = l.line(&l.text("settings.title"), &status);
        if !self.error && !self.persistent(cfg) {
            label = l.line(&label, &l.text("settings.temporary"));
        }
        (label, rows)
    }

    fn persistent(&self, cfg: &Config) -> bool {
        if self.general {
            cfg.persistent()
        } else {
            cfg.personal_persistent(&self.selected)
        }
    }

    #[cfg(feature = "fx-trace")]
    fn trace(&self, cfg: &Config, conflict: bool) -> Trace {
        let (scope, actor) = if self.general {
            ("profile", "")
        } else if self.selected.is_empty() {
            ("roster", "")
        } else {
            ("actor", self.selected.as_str())
        };
        let effective = cfg.settings.get(actor);
        Trace {
            revision: cfg.revision,
            scope,
            actor: if crate::settings::uuid(actor) {
                actor
            } else {
                "-"
            }
            .to_owned(),
            cursor: self.cursor,
            confirm: self.confirm,
            raw: cfg.settings.choice(actor),
            effective: effective.modes,
            belt: effective.belt,
            motion: cfg.settings.motion,
            temporary: !self.persistent(cfg),
            conflict,
            error: self.error,
        }
    }

    pub(crate) fn frame(&mut self, cfg: &mut Config, input: Input) -> Option<Presentation> {
        let Input {
            controller,
            mut click,
            multiple,
            navigation,
        } = input;
        if !self.open || self.epoch != cfg.epoch || self.stale_actor(cfg) {
            self.open = false;
            return None;
        }
        if controller {
            self.cursor.get_or_insert(0);
        }
        let multiple = multiple
            || navigation.conflict
            || (click.is_some() && navigation != NavigationInput::default());
        if multiple {
            self.confirm = None;
            self.cursor = None;
        } else if click.is_some() {
            self.cursor = None;
        } else if navigation != NavigationInput::default() {
            click = self.navigate(cfg, navigation);
        }
        if let Some(row) = click
            && !multiple
        {
            self.click(cfg, row);
            if matches!(row, 0 | 1) || (self.selected.is_empty() && !self.general) {
                self.cursor = None;
            }
        }
        self.refresh_revision(cfg.revision);
        if self.selected.is_empty()
            && !self.general
            && self.roster_version != (cfg.roster_version, cfg.revision)
        {
            self.roster_version = (cfg.roster_version, cfg.revision);
            let roster = Self::roster(cfg, self.others);
            if self.roster != roster {
                self.cursor = None;
                self.roster = roster;
                self.page = 0;
            }
        }
        cfg.select(if self.open && !self.general {
            &self.selected
        } else {
            ""
        });
        if controller {
            self.cursor.get_or_insert(0);
        }
        if !self.open {
            return None;
        }
        let (status, rows) = self.lines(cfg, labels());
        Some(Presentation {
            status,
            rows,
            cursor: self.cursor,
            #[cfg(feature = "fx-trace")]
            trace: self.trace(cfg, multiple),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Actors, Mode};
    use crate::ui::Navigation;
    fn group() -> Config {
        let mut cfg = Config::default();
        let campaign = "12345678-1234-1234-1234-123456789012".to_owned();
        assert!(cfg.world_enter(1, Some(campaign.clone())));
        cfg.apply_world();
        cfg.set_actors(
            cfg.epoch,
            Actors {
                campaign,
                party: [
                    "10000000-0000-0000-0000-000000000000".into(),
                    "20000000-0000-0000-0000-000000000000".into(),
                ]
                .into(),
                names: [
                    ("10000000-0000-0000-0000-000000000000".into(), "A".into()),
                    ("20000000-0000-0000-0000-000000000000".into(), "B".into()),
                ]
                .into(),
            },
        );
        cfg
    }
    #[test]
    fn character_belt_and_reset_never_cross_load_or_actor() {
        let mut c = group();
        let mut m = Sheet::default();
        m.begin(&c, c.actors.names.keys().next().unwrap().clone());
        let a = m.selected.clone();
        m.click(&mut c, 6);
        m.click(&mut c, 1);
        m.click(&mut c, 3);
        assert_ne!(a, m.selected);
        assert_eq!(c.settings.choice(&a).belt, Some(true));
        assert_eq!(c.settings.choice(&m.selected).belt, None);
        m.click(&mut c, 8);
        assert!(
            !c.actors
                .names
                .keys()
                .all(|id| c.settings.choice(id) == Preference::default())
        );
        c.epoch += 1;
        m.click(&mut c, 8);
        assert!(
            !c.actors
                .names
                .keys()
                .all(|id| c.settings.choice(id) == Preference::default())
                && !m.open
        );
        m.begin(&c, a.clone());
        m.click(&mut c, 7);
        m.click(&mut c, 7);
        assert!(
            c.actors
                .names
                .keys()
                .all(|id| c.settings.choice(id) == Preference::default())
        );
    }
    #[test]
    fn revision_change_and_dismissal_drop_stale_confirmations() {
        let mut c = group();
        let mut menu = Sheet::default();
        menu.begin(&c, c.actors.names.keys().next().unwrap().clone());
        menu.click(&mut c, 2);
        menu.click(&mut c, 8);
        assert_eq!(menu.confirm, Some(8));
        c.revision += 1;
        menu.click(&mut c, 8);
        assert!(!menu.open);
        assert_eq!(
            c.actors
                .names
                .keys()
                .filter(|id| c.settings.choice(id) != Preference::default())
                .count(),
            1
        );
        menu.begin(&c, c.actors.names.keys().next().unwrap().clone());
        menu.click(&mut c, 8);
        menu.open = false;
        assert!(!menu.open);
        menu.begin(&c, c.actors.names.keys().next().unwrap().clone());
        assert!(menu.confirm.is_none());
        menu.click(&mut c, 8);
        assert_eq!(
            c.actors
                .names
                .keys()
                .filter(|id| c.settings.choice(id) != Preference::default())
                .count(),
            1
        );
    }
    #[test]
    fn localized_pages_have_complete_rows() {
        let c = group();
        let mut menu = Sheet::default();
        menu.begin(&c, c.actors.names.keys().next().unwrap().clone());
        for &l in crate::ui::language::LANGUAGES.iter() {
            for general in [false, true] {
                menu.general = general;
                let (status, rows) = menu.lines(&c, l);
                assert!(status.contains(&l.text("settings.title")));
                assert!(status.contains(&l.text("settings.temporary")));
                assert!(rows.iter().all(|s| !s.is_empty()));
            }
        }
    }
    #[test]
    fn unresolved_or_conflicting_selection_needs_a_deliberate_actor_choice() {
        let mut c = group();
        let mut menu = Sheet::default();
        let first = c.actors.names.keys().next().unwrap().clone();
        let second = c.actors.names.keys().nth(1).unwrap().clone();
        menu.begin(&c, String::new());
        menu.match_actor(&c, Some(second.clone()), None);
        assert_eq!(menu.selected, second);
        menu.match_actor(&c, Some(first.clone()), Some(second.clone()));
        assert!(menu.selected.is_empty());
        menu.click(&mut c, 3);
        assert_eq!(menu.selected, second);
        assert!(
            c.actors
                .names
                .keys()
                .all(|id| c.settings.choice(id) == Preference::default())
        );
        menu.click(&mut c, 2);
        assert_eq!(
            c.actors
                .names
                .keys()
                .filter(|id| c.settings.choice(id) != Preference::default())
                .count(),
            1
        );
        assert!(c.settings.choice(&first) == Preference::default());
    }
    #[test]
    fn empty_frame_after_an_external_edit_invalidates_reset() {
        let mut c = group();
        let mut menu = Sheet::default();
        menu.begin(&c, c.actors.names.keys().next().unwrap().clone());
        menu.click(&mut c, 2);
        menu.click(&mut c, 8);
        assert_eq!(menu.confirm, Some(8));
        c.revision += 1;
        menu.refresh_revision(c.revision);
        menu.click(&mut c, 8);
        assert_eq!(menu.confirm, Some(8));
        assert_eq!(
            c.actors
                .names
                .keys()
                .filter(|id| c.settings.choice(id) != Preference::default())
                .count(),
            1
        );
    }
    #[test]
    fn arrows_select_only_existing_rows() {
        let mut cfg = group();
        let mut menu = Sheet::default();
        let id = cfg.actors.party.first().unwrap().clone();
        menu.begin(&cfg, id.clone());
        assert_eq!(menu.navigate(&cfg, Navigation::Accept.into()), None);
        menu.navigate(&cfg, Navigation::Down.into());
        menu.navigate(&cfg, Navigation::Down.into());
        let row = menu.navigate(&cfg, Navigation::Accept.into()).unwrap();
        menu.click(&mut cfg, row);
        assert_eq!(cfg.settings.choice(&id).modes[0], Some(Mode::Visible));
        menu.begin(&cfg, String::new());
        menu.navigate(&cfg, Navigation::Up.into());
        menu.navigate(&cfg, Navigation::Up.into());
        assert_eq!(menu.cursor, Some(3));
        cfg.epoch += 1;
        assert_eq!(menu.navigate(&cfg, Navigation::Accept.into()), None);
    }

    #[test]
    fn keys_before_one_ui_update_select_one_choice_and_cannot_double_reset() {
        use Navigation::{Accept, Down, Up};
        let mut cfg = group();
        let id = cfg.actors.party.first().unwrap().clone();
        let mut menu = Sheet::default();
        menu.begin(&cfg, id.clone());
        let keys = |actions: &[Navigation]| {
            let mut input = Input::default();
            for &action in actions {
                input.navigation.push(action);
            }
            input
        };
        let before = cfg.revision;
        let shown = menu
            .frame(&mut cfg, keys(&[Down, Down, Down, Down, Accept]))
            .unwrap();
        assert_eq!(shown.cursor, Some(4));
        assert_eq!(cfg.revision, before + 1);
        assert_eq!(
            cfg.settings.choice(&id).modes,
            [None, None, Some(Mode::Visible), None]
        );
        #[cfg(feature = "fx-trace")]
        {
            assert_eq!(shown.trace.scope, "actor");
            assert_eq!(shown.trace.actor, id);
            assert_eq!(shown.trace.revision, cfg.revision);
            assert_eq!(shown.trace.raw, cfg.settings.choice(&id));
            assert_eq!(shown.trace.effective, cfg.settings.modes);
            assert!(shown.trace.temporary);
        }
        menu.frame(&mut cfg, keys(&[Down, Down, Down, Accept]))
            .unwrap();
        assert_eq!(menu.confirm, Some(7));
        let shown = menu.frame(&mut cfg, keys(&[Accept, Accept])).unwrap();
        assert_eq!(menu.confirm, None);
        assert_eq!(shown.cursor, None);
        assert_eq!(cfg.revision, before + 1);
        #[cfg(feature = "fx-trace")]
        assert!(shown.trace.conflict);
        menu.frame(&mut cfg, keys(&[Up, Up, Up, Accept])).unwrap();
        assert_eq!(menu.confirm, Some(7));
        menu.frame(&mut cfg, keys(&[Accept])).unwrap();
        assert_eq!(cfg.settings.choice(&id), Preference::default());
    }

    #[test]
    fn rapid_navigation_skips_empty_rows_and_never_edits_a_stale_roster() {
        let mut cfg = group();
        let mut sheet = Sheet::default();
        sheet.begin(&cfg, String::new());
        let before = cfg.revision;
        let mut input = Input::default();
        for _ in 0..102 {
            input.navigation.push(Navigation::Up);
        }
        assert_eq!(sheet.frame(&mut cfg, input).unwrap().cursor, Some(3));
        let first = cfg.actors.party.first().unwrap().clone();
        cfg.actors.party.remove(&first);
        cfg.roster_version += 1;
        assert!(
            sheet
                .frame(
                    &mut cfg,
                    Input {
                        navigation: Navigation::Accept.into(),
                        ..Input::default()
                    }
                )
                .is_none()
        );
        assert_eq!(cfg.revision, before);
    }

    #[test]
    fn concurrent_edits_and_roster_changes_cannot_select_a_different_actor() {
        let mut c = group();
        let first = c.actors.names.keys().next().unwrap().clone();
        let mut sheet = Sheet::default();
        sheet.begin(&c, String::new());
        assert!(sheet.frame(&mut c, Input::default()).is_some());
        c.actors.names.remove(&first);
        c.actors.party.remove(&first);
        c.roster_version += 1;
        assert!(
            sheet
                .frame(
                    &mut c,
                    Input {
                        click: Some(2),
                        ..Input::default()
                    }
                )
                .is_none()
        );
        let second = c.actors.names.keys().next().unwrap().clone();
        sheet.begin(&c, second.clone());
        c.revision += 1;
        assert!(
            sheet
                .frame(
                    &mut c,
                    Input {
                        click: Some(2),
                        ..Input::default()
                    }
                )
                .is_none()
        );
        assert_eq!(c.settings.choice(&second), Preference::default());
        sheet.begin(&c, second.clone());
        c.world_leave(1);
        assert!(
            sheet
                .frame(
                    &mut c,
                    Input {
                        controller: true,
                        navigation: Navigation::Accept.into(),
                        ..Input::default()
                    }
                )
                .is_none()
        );
        assert!(!sheet.open);
    }
    #[test]
    fn an_ambiguous_input_cancels_the_pending_reset() {
        let mut c = group();
        let id = c.actors.party.first().unwrap().clone();
        let mut sheet = Sheet::default();
        sheet.begin(&c, id.clone());
        sheet.click(&mut c, 6);
        sheet.click(&mut c, 7);
        assert_eq!(sheet.confirm, Some(7));
        let input = Input {
            click: Some(7),
            multiple: true,
            navigation: Navigation::Accept.into(),
            ..Input::default()
        };
        assert!(sheet.frame(&mut c, input).is_some());
        sheet.click(&mut c, 7);
        assert_eq!(sheet.confirm, Some(7));
        assert_eq!(c.settings.choice(&id).belt, Some(true));
        sheet.click(&mut c, 7);
        assert_eq!(c.settings.choice(&id), Preference::default());
    }

    #[test]
    fn overlapping_clicks_do_not_commit_either_action() {
        let mut c = group();
        let id = c.actors.names.keys().next().unwrap().clone();
        let mut sheet = Sheet::default();
        sheet.begin(&c, id.clone());
        let before = c.revision;
        let input = Input {
            click: Some(6),
            multiple: true,
            navigation: Navigation::Accept.into(),
            ..Input::default()
        };
        assert!(sheet.frame(&mut c, input).is_some());
        assert_eq!(c.revision, before);
        assert_eq!(c.settings.choice(&id), Preference::default());
    }
}
