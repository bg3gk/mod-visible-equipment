//! Only the active campaign is visible to the rendering callbacks.
#![forbid(unsafe_code)]
mod storage;
#[cfg(test)]
mod tests;
use crate::engine::profile::{self, Source};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, LazyLock, Mutex, MutexGuard},
};
use storage::{Book, Storage};
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[repr(u8)]
pub enum Mode {
    #[default]
    Visible,
    ActiveSet,
    CinematicsHidden,
    Hidden,
}
impl Mode {
    pub const ALL: [Self; 4] = [
        Self::Visible,
        Self::ActiveSet,
        Self::CinematicsHidden,
        Self::Hidden,
    ];
    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % 4]
    }
}

pub type Modes = [Mode; 4];
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Preference {
    pub modes: [Option<Mode>; 4],
    pub belt: Option<bool>,
}
impl Preference {
    pub fn cycle(&mut self, slot: usize) {
        self.modes[slot] = match self.modes[slot] {
            None => Some(Mode::Visible),
            Some(Mode::Hidden) => None,
            Some(m) => Some(m.next()),
        }
    }
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum WeaponSet {
    #[default]
    Unknown,
    Melee,
    Ranged,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub belt: bool,
    pub motion: bool,
    pub modes: Modes,
    #[serde(skip)]
    personal: Arc<BTreeMap<u128, Preference>>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            belt: true,
            motion: true,
            modes: Modes::default(),
            personal: Arc::default(),
        }
    }
}
pub fn uuid(s: &str) -> bool {
    s.len() == 36
        && s != "00000000-0000-0000-0000-000000000000"
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn key(s: &str) -> Option<u128> {
    if !uuid(s) {
        return None;
    }
    Some(s.bytes().filter(|&c| c != b'-').fold(0u128, |n, c| {
        (n << 4)
            | u128::from(if c <= b'9' {
                c - b'0'
            } else {
                c.to_ascii_lowercase() - b'a' + 10
            })
    }))
}
pub struct Effective {
    pub belt: bool,
    pub modes: Modes,
}
impl Settings {
    pub fn choice(&self, id: &str) -> Preference {
        if self.personal.is_empty() {
            return Preference::default();
        }
        key(id)
            .and_then(|k| self.personal.get(&k))
            .copied()
            .unwrap_or_default()
    }
    pub fn get(&self, id: &str) -> Effective {
        let pref = self.choice(id);
        Effective {
            belt: pref.belt.unwrap_or(self.belt),
            modes: std::array::from_fn(|i| pref.modes[i].unwrap_or(self.modes[i])),
        }
    }
    fn initial() -> Self {
        crate::host::package()
            .and_then(|home| {
                profile::text(&home.join("Defaults/settings.toml"), Source::Package).ok()
            })
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }
}
#[derive(Default, Clone)]
pub struct Actors {
    pub campaign: String,
    pub names: BTreeMap<String, String>,
    pub party: BTreeSet<String>,
}
#[derive(Default)]
pub struct Config {
    pub settings: Settings,
    pub actors: Actors,
    pub revision: u64,
    pub roster_version: u64,
    pub epoch: u64,
    host_generation: u64,
    host_active: bool,
    pending: Option<String>,
    store: Option<Storage>,
    book: Book,
    touched: BTreeSet<u128>,
    protected: BTreeSet<u128>,
    pub editing: Option<u128>,
    commit_failed: bool,
    unsaved_actors: BTreeSet<u128>,
}
impl Config {
    pub fn unload(&mut self) {
        self.flush();
        *self = Self {
            epoch: self.epoch.wrapping_add(1),
            revision: self.revision.wrapping_add(1),
            settings: Settings::initial(),
            host_generation: self.host_generation,
            ..Default::default()
        };
    }
    pub fn load_profile(&mut self, path: &Path) -> std::io::Result<()> {
        self.unload();
        let (store, book, saved) = Storage::load(path)?;
        self.store = Some(store);
        self.book = book;
        if let Some(settings) = saved {
            self.settings = settings;
        }
        Ok(())
    }
    pub fn flush(&mut self) {
        // Recency updates cannot authorize a second attempt at a rejected edit.
        if self.book.touched && !self.commit_failed {
            self.persist();
        }
    }
    pub fn detach_world(&mut self) {
        self.flush();
        self.clear_world();
    }
    fn clear_world(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.revision = self.revision.wrapping_add(1);
        self.actors = Actors::default();
        self.touched.clear();
        self.protected.clear();
        self.editing = None;
        self.clear_personal();
    }
    /// Host events arrive on the SDL thread. Invalidate queued edits now and
    /// hand only a copied identity to the next client equipment pass.
    pub fn world_enter(&mut self, generation: u64, campaign: Option<String>) -> bool {
        if generation <= self.host_generation {
            return false;
        }
        self.clear_world();
        self.host_active = true;
        self.host_generation = generation;
        self.pending = Some(campaign.filter(|id| uuid(id)).unwrap_or_default());
        true
    }
    pub fn world_leave(&mut self, generation: u64) {
        // A missed enter must not let an older campaign keep accepting edits.
        if generation < self.host_generation
            || generation == self.host_generation && !self.host_active
        {
            return;
        }
        self.host_generation = generation;
        self.host_active = false;
        self.pending = None;
        self.clear_world();
    }
    pub fn apply_world(&mut self) {
        let Some(campaign) = self.pending.take() else {
            return;
        };
        if let Some(cid) = key(&campaign) {
            self.actors.campaign = campaign;
            self.settings.personal = Arc::new(self.book.open_campaign(cid));
        }
    }
    pub fn known(&self, id: &str) -> bool {
        self.actors.names.contains_key(id) || self.settings.choice(id) != Preference::default()
    }
    pub fn roster(&self, others: bool) -> Vec<String> {
        if !others {
            return self.actors.party.iter().cloned().collect();
        }
        let mut ids = self
            .actors
            .names
            .keys()
            .filter(|id| !self.actors.party.contains(*id))
            .cloned()
            .collect::<Vec<_>>();
        // Hidden and unloaded actors are identifiable only by their previously edited UUID.
        for n in self.settings.personal.keys() {
            let hex = format!("{n:032x}");
            let id = format!(
                "{}-{}-{}-{}-{}",
                &hex[..8],
                &hex[8..12],
                &hex[12..16],
                &hex[16..20],
                &hex[20..]
            );
            if !self.actors.names.contains_key(&id) {
                ids.push(id)
            }
        }
        ids
    }
    pub fn has_actors(&self) -> bool {
        !self.actors.names.is_empty() || !self.settings.personal.is_empty()
    }
    pub fn set_actors(&mut self, epoch: u64, actors: Actors) {
        // A world change can interleave roster enumeration.
        if epoch != self.epoch || self.pending.is_some() || actors.campaign != self.actors.campaign
        {
            return;
        }
        if self.actors.names != actors.names || self.actors.party != actors.party {
            self.roster_version = self.roster_version.wrapping_add(1);
        }
        if let Some(cid) = key(&actors.campaign) {
            self.protected.clear();
            self.protected
                .extend(actors.party.iter().filter_map(|id| key(id)));
            let present = actors
                .names
                .keys()
                .filter_map(|id| key(id))
                .filter(|k| self.settings.personal.contains_key(k))
                .collect::<BTreeSet<_>>();
            let fresh = present
                .difference(&self.touched)
                .copied()
                .collect::<BTreeSet<_>>();
            self.touched = present;
            if !fresh.is_empty() {
                self.book.touch(cid, &fresh);
            }
        }
        self.actors = actors;
    }
    pub fn select(&mut self, id: &str) {
        self.editing = key(id)
    }
    fn persist(&mut self) {
        if let Some(store) = &self.store {
            self.commit_failed = match store.write(&mut self.book, &self.settings) {
                Ok(()) => false,
                Err(e) => {
                    crate::log(format!("Preferences could not be committed: {e}"));
                    true
                }
            };
        }
    }
    pub fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.persist();
    }
    pub fn edit_actor(&mut self, id: &str, pref: Preference) -> bool {
        let Some(actor) = key(id).filter(|_| self.known(id)) else {
            return false;
        };
        let saved = key(&self.actors.campaign).and_then(|cid| {
            let mut protected = self.protected.clone();
            protected.extend(self.editing);
            self.book.put(cid, actor, pref, &protected).ok()
        });
        let rows = Arc::make_mut(&mut self.settings.personal);
        if let Some(Some(evicted)) = saved {
            rows.remove(&evicted);
        }
        if pref == Preference::default() {
            rows.remove(&actor);
        } else {
            rows.insert(actor, pref);
        }
        self.revision = self.revision.wrapping_add(1);
        if saved.is_some() {
            self.unsaved_actors.remove(&actor);
            self.persist()
        } else if uuid(&self.actors.campaign) {
            // Every eviction candidate is protected. Another character's
            // successful write cannot make this in-memory choice durable.
            self.unsaved_actors.insert(actor);
        }
        true
    }
    fn clear_personal(&mut self) {
        self.settings.personal = Arc::default();
        self.unsaved_actors.clear();
    }
    pub fn reset_campaign(&mut self) {
        self.clear_personal();
        if let Some(cid) = key(&self.actors.campaign) {
            self.book.clear_campaign(cid);
            self.changed();
        } else {
            self.revision = self.revision.wrapping_add(1);
        }
    }
    pub fn reset_all(&mut self) {
        self.book = Book::default();
        self.clear_personal();
        self.changed();
    }
    pub fn reset_defaults(&mut self) {
        let initial = Settings::initial();
        self.settings.modes = initial.modes;
        self.settings.belt = initial.belt;
        self.settings.motion = initial.motion;
        self.changed();
    }
    pub fn persistent(&self) -> bool {
        self.store.is_some() && !self.commit_failed
    }
    pub fn personal_persistent(&self, id: &str) -> bool {
        self.persistent()
            && uuid(&self.actors.campaign)
            && if id.is_empty() {
                self.unsaved_actors.is_empty()
            } else {
                key(id).is_some_and(|id| !self.unsaved_actors.contains(&id))
            }
    }
}
pub fn config() -> MutexGuard<'static, Config> {
    static CURRENT: LazyLock<Mutex<Config>> = LazyLock::new(|| {
        Mutex::new(Config {
            revision: 1,
            ..Default::default()
        })
    });
    CURRENT.lock().unwrap_or_else(|e| e.into_inner())
}
