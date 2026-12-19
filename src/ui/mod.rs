//! Game-local controls. No game objects leave the UI callback.
#![forbid(unsafe_code)]
pub(crate) mod controls;
pub(crate) mod language;
pub(crate) mod preferences;
pub(crate) mod slots;
pub(crate) use crate::engine::ui::{State, controller_active, wares, wares_epoch};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Navigation {
    Up,
    Down,
    Accept,
}
// Arrow presses commute on one circular list. Stop at a single activation,
// as the resulting menu, character or reset confirmation may be different.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct NavigationInput {
    steps: Option<i32>,
    accept: bool,
    conflict: bool,
}
impl NavigationInput {
    fn push(&mut self, action: Navigation) {
        if self.accept || self.conflict {
            self.conflict = true;
        } else if action == Navigation::Accept {
            self.accept = true;
        } else {
            let delta = if action == Navigation::Up { -1 } else { 1 };
            self.steps = self.steps.unwrap_or(0).checked_add(delta);
            self.conflict = self.steps.is_none();
        }
    }
}
impl From<Navigation> for NavigationInput {
    fn from(action: Navigation) -> Self {
        let mut input = Self::default();
        input.push(action);
        input
    }
}

#[derive(Default)]
struct SheetKeys {
    owner: Option<(u64, u64)>,
    pending: NavigationInput,
}
impl SheetKeys {
    fn register(&mut self, owner: Option<(u64, u64)>) {
        if self.owner != owner {
            self.owner = owner;
            self.pending = NavigationInput::default();
        }
    }
    fn push(&mut self, action: Navigation) {
        if self.owner.is_some() {
            self.pending.push(action);
        }
    }
    fn take(
        &mut self,
        owner: (u64, u64),
        pad: Option<Navigation>,
        clicked: bool,
    ) -> NavigationInput {
        let mut input = if self.owner == Some(owner) {
            std::mem::take(&mut self.pending)
        } else {
            NavigationInput::default()
        };
        if let Some(action) = pad {
            if input == NavigationInput::default() {
                input.push(action);
            } else {
                input.conflict = true;
            }
        }
        if input.accept || clicked {
            // No more keys may target this page while it is being replaced.
            self.register(None);
        }
        input
    }
}
static SHEET: std::sync::LazyLock<Mutex<SheetKeys>> = std::sync::LazyLock::new(Mutex::default);
pub(crate) fn register_sheet(owner: Option<(u64, u64)>) {
    SHEET
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .register(owner);
}
pub(crate) fn take_navigation(
    epoch: u64,
    owner: u64,
    pad: Option<Navigation>,
    clicked: bool,
) -> NavigationInput {
    SHEET
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take((epoch, owner), pad, clicked)
}
fn navigation(value: u64) -> Option<Navigation> {
    // SDL arrow key codes and Return. Ignore modified shortcuts.
    if (value >> 32) & 0xfff != 0 {
        return None;
    }
    match value as u32 {
        1_073_741_906 => Some(Navigation::Up),
        1_073_741_905 => Some(Navigation::Down),
        13 => Some(Navigation::Accept),
        _ => None,
    }
}

static SHORTCUT: Mutex<Option<u64>> = Mutex::new(None);

#[derive(Clone, Copy)]
pub(crate) struct Shortcut {
    pub epoch: u64,
    pub split: bool,
}
impl Shortcut {
    pub fn current(self, epoch: u64) -> bool {
        self.epoch == epoch
    }
}

fn shortcut(value: u64) -> bool {
    const SDL_F11: u32 = 1_073_741_892;
    const SHIFT: u16 = 3;
    value as u32 == SDL_F11 && (value >> 32) as u16 & SHIFT != 0
}

pub(crate) fn key_down(value: u64) {
    if let Some(action) = navigation(value) {
        SHEET.lock().unwrap_or_else(|e| e.into_inner()).push(action);
        return;
    }
    if !shortcut(value) {
        return;
    }
    let epoch = crate::settings::config().epoch;
    let old = SHORTCUT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(epoch);
    if old != Some(epoch) {
        crate::log("Settings shortcut Shift+F11 received");
    }
}

pub(crate) fn shortcut_pending() -> bool {
    SHORTCUT.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

pub(crate) fn take_shortcut(available: bool) -> Option<Shortcut> {
    if !available {
        return None;
    }
    let epoch = SHORTCUT.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    Some(Shortcut {
        epoch,
        split: false,
    })
}

pub fn install() {
    crate::engine::ui::install();
}

#[cfg(test)]
mod tests {
    use super::{Navigation::*, NavigationInput, SheetKeys};

    #[test]
    fn keyboard_input_targets_one_visible_page() {
        let mut keys = SheetKeys::default();
        keys.push(Accept);
        let owner = (13, 7);
        keys.register(Some(owner));
        for key in [Down, Down, Up, Down, Accept] {
            keys.push(key);
        }
        let input = keys.take(owner, None, false);
        assert_eq!(input.steps, Some(2));
        assert!(input.accept && !input.conflict);
        keys.push(Accept);
        keys.register(Some(owner));
        assert_eq!(keys.take(owner, None, false), NavigationInput::default());

        for other in [(13, 8), (14, 7)] {
            keys.register(Some(owner));
            keys.push(Down);
            keys.push(Accept);
            keys.register(Some(other));
            assert_eq!(keys.take(other, None, false), NavigationInput::default());
        }
    }
    #[test]
    fn distinct_inputs_cannot_confirm_each_other() {
        let owner = (14, 2);
        let mut keys = SheetKeys::default();
        keys.register(Some(owner));
        keys.push(Accept);
        keys.push(Accept);
        assert!(keys.take(owner, None, false).conflict);
        keys.register(Some(owner));
        keys.push(Down);
        assert!(keys.take(owner, Some(Accept), false).conflict);
        assert_eq!(keys.take(owner, Some(Up), false), Up.into());
    }

    #[test]
    fn device_switch_waits_for_a_visible_host() {
        *super::SHORTCUT.lock().unwrap() = Some(81);
        assert!(super::take_shortcut(false).is_none());
        assert!(super::shortcut_pending());
        assert!(super::take_shortcut(true).unwrap().current(81));
        assert!(!super::shortcut_pending());
        assert!(super::take_shortcut(true).is_none());
    }
    #[test]
    fn queued_shortcut_cannot_cross_a_load() {
        let pending = super::Shortcut {
            epoch: 71,
            split: false,
        };
        assert!(pending.current(71));
        assert!(!pending.current(72));
    }
    #[test]
    fn shortcut_requires_shift_and_f11() {
        let f11 = 1_073_741_892;
        assert!(!super::shortcut(f11));
        assert!(super::shortcut(f11 | 1 << 32));
        assert!(super::shortcut(f11 | 2 << 32));
        assert!(!super::shortcut((f11 + 1) | (1 << 32)));
    }
}
