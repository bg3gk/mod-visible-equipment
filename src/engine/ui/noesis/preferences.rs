//! This state contains copied values only. Acquire every Noesis node again
//! inside the UI callback, including when two clients share a viewport.
use super::*;
use crate::ui::preferences::{Input, Sheet};
#[cfg(feature = "fx-trace")]
use crate::ui::preferences::{Presentation, Trace};

#[derive(Default)]
pub(super) struct Menu {
    sheet: Sheet,
    bind_active: bool,
    controller_shortcut: bool,
    owner: u64,
    player: String,
    phase: Phase,
    pub(super) visited: bool,
    pub(super) request: Option<(String, u64)>,
    #[cfg(feature = "fx-trace")]
    last: Option<(Trace, bool, bool, bool)>,
}

/// ContentRoot can publish a visible page before its visual children exist.
/// Only a visible Grid can receive the settings widget.
pub(super) fn parent_grid(page: Element) -> Option<Element> {
    let mut queue = vec![page];
    for i in 0..64 {
        let node = *queue.get(i)?;
        if cast(node, layout().grid) != 0 && visible(node) {
            return Some(node);
        }
        queue.extend(children(node).take(64 - queue.len()));
    }
    None
}

impl Menu {
    pub(super) fn finish(&mut self, shortcut: bool) {
        let closing = self.sheet.open || self.visited;
        if !self.visited {
            if self.sheet.open {
                // A keyboard shortcut can rebuild the controller HUD between
                // mounting our widget and its Loaded event. Carry only that
                // pending open across the gap. Never transfer a visible sheet.
                self.controller_shortcut &= self.phase == Phase::Mounted
                    && self.player.is_empty()
                    && !shortcut
                    && self.request.is_none();
                if self.controller_shortcut {
                    log("Settings waiting for keyboard HUD after controller layout change");
                } else {
                    log("Settings closed: previous host is unavailable");
                }
                self.sheet.open = false;
            } else if shortcut || self.request.is_some() {
                log("Settings unavailable: no supported visible host");
            }
        } else if !self.sheet.open {
            self.controller_shortcut = false;
        }
        if closing {
            crate::ui::register_sheet(
                (self.sheet.open && self.phase == Phase::Visible)
                    .then_some((self.sheet.epoch, self.owner)),
            );
        }
        if !self.sheet.open && closing {
            config().select("");
        }
        self.request = None;
        self.visited = false;
    }

    pub(super) fn active(&self) -> bool {
        self.sheet.open
    }

    pub(super) fn awaiting_hud(&self) -> bool {
        !self.sheet.open && self.controller_shortcut
    }

    /// Called for the first supported host after a layout change. The caller
    /// validates the world epoch exactly as it does for a fresh shortcut.
    pub(super) fn resume_shortcut(&mut self, keyboard_hud: bool) -> Option<crate::ui::Shortcut> {
        if self.sheet.open
            || !std::mem::take(&mut self.controller_shortcut)
            || !keyboard_hud
            || self.request.is_some()
        {
            return None;
        }
        Some(crate::ui::Shortcut {
            epoch: self.sheet.epoch,
            split: false,
        })
    }

    fn reject(&mut self, host: &str, reason: &str) {
        self.sheet.open = false;
        self.visited = true;
        log(format!("Settings unavailable on {host}: {reason}"));
    }

    fn same_player(&mut self, user: &str) -> bool {
        // The player binding can complete after the widget enters the tree.
        if self.player.is_empty() {
            self.player = user.to_owned();
            true
        } else {
            self.player == user
        }
    }

    pub(super) fn visit(
        &mut self,
        page: Element,
        shortcut: Option<crate::ui::Shortcut>,
        edges: Option<&mut Edges>,
    ) {
        if self.visited || (self.request.is_none() && shortcut.is_none() && !self.sheet.open) {
            return;
        }
        let starting = !self.sheet.open;
        let host = string(page, layout().name);
        let controller = host.ends_with("_c");
        let Some(parent) = parent_grid(page) else {
            if starting {
                self.reject(&host, "no visible parent grid");
            }
            return;
        };
        let mut root = direct(parent, c"VEPreferences");
        if starting && root == 0 {
            root = attach(parent, &controls::preferences::menu(controller));
            if root == 0 {
                self.reject(&host, "Noesis could not mount the settings control");
                return;
            }
        }
        if root == 0 || (!starting && text(root, c"VEIdentity") != self.owner.to_string()) {
            return;
        }
        // Once claimed, this input cannot also reopen another visible panel.
        self.visited = true;
        let toggle = find(root, c"VEActive");
        if toggle == 0 {
            self.reject(&host, "VEActive missing");
            return;
        }
        if starting {
            let bind_active = self.request.is_none() && shortcut.is_some_and(|key| !key.split);
            let (actor, epoch) = self
                .request
                .take()
                .unwrap_or_else(|| (String::new(), shortcut.map_or(0, |key| key.epoch)));
            {
                let cfg = config();
                if epoch != cfg.epoch
                    || (!actor.is_empty() && !cfg.actors.names.contains_key(&actor))
                {
                    drop(cfg);
                    self.reject(&host, "stale character or world");
                    return;
                }
                *self = Self {
                    owner: self.owner.wrapping_add(1),
                    ..Default::default()
                };
                self.sheet.begin(&cfg, actor);
                self.bind_active = bind_active;
                self.controller_shortcut = bind_active && host == "PartyLine_c";
                self.visited = true;
            }
            if checked(toggle) {
                set_checked(toggle, false);
            }
            set_label(root, c"VEIdentity", &self.owner.to_string());
            log(format!("Settings requested on {host}"));
        } else if shortcut.is_some() || !visible(root) {
            self.sheet.open = false;
            set_checked(toggle, false);
            log(format!("Settings dismissed on {host}"));
            return;
        }

        if text(root, c"VELoaded") != "Ready" {
            if starting {
                log(format!("Settings waiting for {host} Loaded"));
            } else if self.phase != Phase::Mounted {
                self.reject(&host, "widget unloaded");
            }
            return;
        }
        let submit = self.phase == Phase::Mounted;
        if submit && self.bind_active {
            let player = actor_id(&text(root, c"VEPlayerActor"));
            let page_actor = actor_id(&text(root, c"VEPageActor"));
            self.sheet.match_actor(&config(), player, page_actor);
        }
        if !submit && !checked(toggle) {
            if self.phase == Phase::Requested {
                self.reject(&host, "context menu closed before confirmation");
            } else {
                self.sheet.open = false;
                log(format!("Settings closed on {host}"));
            }
            return;
        }
        let user = text(root, c"VEUser");
        if !self.same_player(&user) {
            self.reject(&host, "player changed");
            set_checked(toggle, false);
            return;
        }
        if !submit {
            if !is_open(root) {
                self.reject(&host, "context menu did not report IsOpen");
                set_checked(toggle, false);
                return;
            }
            self.confirm_open(root, &host);
        }
        let mut click = None;
        let mut multiple = false;
        let mut buttons = [0; 10];
        for (i, target) in buttons.iter_mut().enumerate() {
            let key = CString::new(format!("VEAction{i}")).unwrap();
            let button = find(root, &key);
            if button == 0 {
                self.reject(&host, &format!("missing VEAction{i}"));
                set_checked(toggle, false);
                return;
            }
            *target = button;
            if !controller && consume(button) && !submit && click.replace(i).is_some() {
                multiple = true;
            }
        }
        // A context menu contains one stock item. Its native focus stays on
        // the first child, so the same cursor drives selection and highlighting.
        let pad_action = if controller && !submit {
            edges.and_then(|e| e.navigation(&user))
        } else {
            None
        };
        let navigation =
            crate::ui::take_navigation(self.sheet.epoch, self.owner, pad_action, click.is_some());
        let Some(presentation) = self.sheet.frame(
            &mut config(),
            Input {
                controller,
                click,
                multiple,
                navigation,
            },
        ) else {
            set_checked(toggle, false);
            log(format!(
                "Settings dismissed on {host} after selection or world change"
            ));
            return;
        };
        set_label(root, c"VEStatus", &presentation.status);
        for (i, value) in presentation.rows.iter().enumerate() {
            if controller {
                let selected = presentation.cursor == Some(i);
                if checked(buttons[i]) != selected {
                    set_checked(buttons[i], selected);
                }
            }
            let key = CString::new(format!("VERow{i}")).unwrap();
            set_label(root, &key, value);
        }
        if submit {
            self.phase = Phase::Requested;
            set_checked(toggle, true);
            if is_open(root) {
                self.confirm_open(root, &host);
            }
        }
        #[cfg(feature = "fx-trace")]
        if self.phase == Phase::Visible {
            self.observe(root, toggle, presentation);
        }
    }

    #[cfg(feature = "fx-trace")]
    fn observe(&mut self, root: Element, toggle: Element, presentation: Presentation) {
        use std::sync::atomic::AtomicU32;
        static SAMPLES: AtomicU32 = AtomicU32::new(0);
        const LIMIT: u32 = 96;
        let Presentation {
            status,
            rows,
            trace,
            ..
        } = presentation;
        if self
            .last
            .as_ref()
            .is_some_and(|(last, open, status, rows)| *last == trace && *open && *status && *rows)
            || SAMPLES.load(Ordering::Relaxed) > LIMIT
        {
            return;
        }
        // Verify the labels through the native controls without logging
        // translated text or character names. Pixels need a separate capture.
        let matches = |name: &CStr, expected: &str| {
            let label = find(root, name);
            label != 0 && string(label, layout().text) == expected
        };
        let open = checked(toggle) && is_open(root);
        let status_match = open && matches(c"VEStatus", &status);
        let rows_match = open
            && rows.iter().enumerate().all(|(i, expected)| {
                matches(&CString::new(format!("VERow{i}")).unwrap(), expected)
            });
        let sample = (trace, open, status_match, rows_match);
        if self.last.as_ref() == Some(&sample) {
            return;
        }
        let trace = &sample.0;
        match SAMPLES.fetch_add(1, Ordering::Relaxed) {
            0..LIMIT => log(format!(
                "Settings state epoch={} owner={} revision={} scope={} cursor={:?} confirm={:?} actor={} raw={:?} effective={:?} belt={} motion={} temporary={} conflict={} error={} open={open} status_match={status_match} rows_match={rows_match}",
                self.sheet.epoch,
                self.owner,
                trace.revision,
                trace.scope,
                trace.cursor,
                trace.confirm,
                trace.actor,
                trace.raw,
                trace.effective,
                trace.belt,
                trace.motion,
                trace.temporary,
                trace.conflict,
                trace.error
            )),
            LIMIT => log(format!("Settings state sample limit={LIMIT}")),
            _ => {}
        }
        self.last = Some(sample);
    }

    fn confirm_open(&mut self, root: Element, host: &str) {
        if self.phase != Phase::Visible {
            self.phase = Phase::Visible;
            // Read the visible controls back through Noesis. These two
            // labels carry no character names, campaign IDs or user values.
            let locale = crate::host::locale().unwrap_or_default();
            let status = text(root, c"VEStatus");
            let tabs = text(root, c"VERow0");
            log(format!(
                "Settings opened on {host} (IsOpen) locale={locale} status={status:?} tabs={tabs:?}"
            ));
        }
    }
}

#[derive(Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Mounted,
    Requested,
    Visible,
}

fn is_open(root: Element) -> bool {
    matches!(text(root, c"VEIsOpen").as_str(), "true" | "True" | "1")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_an_unopened_single_player_shortcut_follows_a_rebuilt_hud() {
        let pending = || Menu {
            sheet: {
                let mut sheet = Sheet::default();
                sheet.open = true;
                sheet.epoch = 12;
                sheet
            },
            controller_shortcut: true,
            ..Menu::default()
        };
        let mut menu = pending();
        menu.finish(false);
        assert!(menu.awaiting_hud());
        let key = menu.resume_shortcut(true).unwrap();
        assert!(!menu.awaiting_hud());
        assert!(key.current(12));
        assert!(!key.current(13));
        assert!(menu.resume_shortcut(true).is_none());

        let mut replaced = pending();
        replaced.finish(false);
        assert!(replaced.resume_shortcut(false).is_none());
        assert!(replaced.resume_shortcut(true).is_none());
        for mut menu in [
            Menu {
                phase: Phase::Visible,
                ..pending()
            },
            Menu {
                player: "1".into(),
                ..pending()
            },
            Menu {
                request: Some(("actor".into(), 12)),
                ..pending()
            },
            Menu {
                sheet: Sheet::default(),
                visited: true,
                ..pending()
            },
            Menu {
                controller_shortcut: false,
                ..pending()
            },
        ] {
            menu.finish(false);
            assert!(menu.resume_shortcut(true).is_none());
        }
    }

    #[test]
    fn late_binding_cannot_transfer_input_to_another_player() {
        let mut menu = Menu::default();
        assert!(menu.same_player(""));
        assert!(menu.same_player("1"));
        assert!(!menu.same_player("2"));
        assert!(!menu.same_player(""));
        menu.visited = true;
        menu.sheet.open = false;
        menu.finish(true);
        assert!(!menu.sheet.open && !menu.visited);
    }
}
