//! GateKit owns the selected context, owner check and durable publication.
//! Only stable actor UUIDs and explicit choices enter the Save record.
use super::*;
use gatekit_sdk::storage::{Error, Publication, Schema, Scope};
use sha2::{Digest, Sha256};
use std::io;
type Rows = BTreeMap<u128, Preference>;
const ROW_BYTES: usize = size_of::<u128>() + size_of::<u16>();
pub(super) const MAX_ACTORS: usize = gatekit_sdk::STORAGE_SECTION_LIMIT / ROW_BYTES;
fn bad() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid Visible Equipment settings",
    )
}
impl Preference {
    fn pack(self) -> u16 {
        let mut bits = match self.belt {
            None => 0,
            Some(true) => 1,
            Some(false) => 2,
        };
        for mode in self.modes.into_iter().rev() {
            bits = (bits << 3) | mode.map_or(0, |m| m as u16 + 1);
        }
        bits
    }
    fn unpack(mut bits: u16) -> io::Result<Self> {
        let mut value = Self::default();
        for mode in &mut value.modes {
            let key = bits & 7;
            if key != 0 {
                *mode = Some(*Mode::ALL.get(key as usize - 1).ok_or_else(bad)?)
            }
            bits >>= 3;
        }
        value.belt = match bits {
            0 => None,
            1 => Some(true),
            2 => Some(false),
            _ => return Err(bad()),
        };
        Ok(value)
    }
}

const CHOICES: &str = "u16le:4 slots melee main/off then ranged main/off, low 3 bits first, 0 inherit 1 visible 2 active set 3 cinematics hidden 4 hidden, remaining bits belt 0 inherit 1 true 2 false";

fn schema(scope: Scope) -> Schema<'static> {
    use std::sync::LazyLock;
    static PROFILE: LazyLock<String> = LazyLock::new(|| {
        format!(
            "{:x}",
            Sha256::digest(format!("motion u8 boolean + explicit {CHOICES}"))
        )
    });
    static NPC: LazyLock<String> = LazyLock::new(|| {
        format!(
            "{:x}",
            Sha256::digest(format!(
                "ascending nonzero uuid u128be + nonempty {CHOICES} repeated"
            ))
        )
    });
    let (key, id, digest) = if scope == Scope::Profile {
        ("defaults", "visible-equipment/defaults", &*PROFILE)
    } else {
        ("npc", "visible-equipment/npc", &*NPC)
    };
    Schema {
        key,
        id,
        digest,
        encoding: "binary",
        public: false,
    }
}

fn decode_profile(bytes: &[u8]) -> io::Result<Settings> {
    let &[motion @ 0..=1, a, b] = bytes else {
        return Err(bad());
    };
    let p = Preference::unpack(u16::from_le_bytes([a, b]))?;
    let [Some(m0), Some(m1), Some(m2), Some(m3)] = p.modes else {
        return Err(bad());
    };
    Ok(Settings {
        motion: motion != 0,
        belt: p.belt.ok_or_else(bad)?,
        modes: [m0, m1, m2, m3],
        ..Settings::default()
    })
}
fn encode_profile(s: &Settings) -> [u8; 3] {
    let [a, b] = Preference {
        modes: s.modes.map(Some),
        belt: Some(s.belt),
    }
    .pack()
    .to_le_bytes();
    [u8::from(s.motion), a, b]
}

fn decode_rows(bytes: &[u8]) -> io::Result<Rows> {
    let (chunks, tail) = bytes.as_chunks::<ROW_BYTES>();
    if !tail.is_empty() || chunks.len() > MAX_ACTORS || chunks.is_empty() {
        return Err(bad());
    }
    let mut rows = Rows::new();
    let mut prior = 0;
    for chunk in chunks {
        let (id, bits) = chunk.split_at(size_of::<u128>());
        let id = u128::from_be_bytes(id.try_into().unwrap());
        let pref = Preference::unpack(u16::from_le_bytes(bits.try_into().unwrap()))?;
        if id <= prior || pref == Preference::default() {
            return Err(bad());
        }
        prior = id;
        rows.insert(id, pref);
    }
    Ok(rows)
}
fn encode_rows(rows: &Rows) -> Option<Vec<u8>> {
    if rows.is_empty() {
        return None;
    }
    let mut bytes = Vec::with_capacity(rows.len() * ROW_BYTES);
    for (id, pref) in rows {
        bytes.extend(id.to_be_bytes());
        bytes.extend(pref.pack().to_le_bytes());
    }
    Some(bytes)
}

#[derive(Default)]
pub(super) struct Profile {
    pub(super) loaded: bool,
    ticket: Option<Result<u32, Error>>,
}

impl Profile {
    pub(super) fn load(&mut self) -> io::Result<Option<Settings>> {
        let data = crate::host::load(Scope::Profile, schema(Scope::Profile))
            .map_err(|e| io::Error::other(format!("{e:?}")))?;
        let settings = data.as_deref().map(decode_profile).transpose()?;
        self.loaded = true;
        Ok(settings)
    }
    pub(super) fn write(&mut self, settings: &Settings) {
        if self.loaded {
            let result = crate::host::store(
                Scope::Profile,
                schema(Scope::Profile),
                Some(&encode_profile(settings)),
            );
            if let Err(e) = result {
                crate::log(format!("Profile write unavailable: {e:?}"));
            }
            self.ticket = Some(result);
        }
    }
    pub(super) fn published(&self) -> bool {
        self.loaded
            && match self.ticket {
                None => true,
                Some(Ok(ticket)) => {
                    crate::host::publication(ticket) == Some(Publication::Published)
                }
                Some(Err(_)) => false,
            }
    }
}

#[derive(Default)]
pub(super) struct Save {
    pub(super) loaded: bool,
    dirty: bool,
    staged: Option<u64>,
}

impl Save {
    pub(super) fn load(&mut self, generation: u64, host: bool) -> Rows {
        *self = Self::default();
        if !host {
            return Rows::new();
        }
        let scope = Scope::Save(generation);
        let result = crate::host::load(scope, schema(scope)).and_then(|value| {
            value
                .as_deref()
                .map(decode_rows)
                .transpose()
                .map_err(|_| Error::Invalid)
        });
        match result {
            Ok(rows) => {
                self.loaded = true;
                rows.unwrap_or_default()
            }
            Err(e) => {
                crate::log(format!(
                    "NPC settings unavailable for generation {generation}: {e:?}"
                ));
                Rows::new()
            }
        }
    }
    pub(super) fn changed(&mut self) {
        self.dirty = true;
        self.staged = None;
    }
    pub(super) fn published(&self) -> bool {
        self.loaded && !self.dirty
    }
}

impl Config {
    pub(crate) fn before_save(&mut self, generation: u64, transaction: u64) {
        if generation != self.host_generation
            || !self.host_active
            || transaction == 0
            || !self.save.loaded
            || !self.save.dirty
        {
            return;
        }
        let scope = Scope::Save(generation);
        let data = encode_rows(&self.settings.personal);
        self.save.staged = match crate::host::store(scope, schema(scope), data.as_deref()) {
            Ok(0) => Some(transaction),
            result => {
                crate::log(format!("NPC settings could not be staged: {result:?}"));
                None
            }
        };
    }
    pub(crate) fn after_save(&mut self, generation: u64, transaction: u64) {
        if generation != self.host_generation || !self.host_active {
            return;
        }
        if transaction == 0 {
            self.save.staged = None;
        } else if self.save.staged == Some(transaction) {
            self.save.staged = None;
            self.save.dirty = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ACTOR: &str = "fbce382a-8223-413b-a64b-d94834845626";
    fn save(mode: Mode) -> Vec<u8> {
        let pref = Preference {
            belt: None,
            modes: [Some(mode), None, None, None],
        };
        encode_rows(&Rows::from([(key(ACTOR).unwrap(), pref)])).unwrap()
    }
    #[test]
    fn load_exact_revision_in_another_profile() {
        let a = save(Mode::Visible);
        let b = save(Mode::Hidden);
        let mut profile = Settings::default();
        let local = encode_profile(&profile);
        for (data, expected) in [(&a, Mode::Visible), (&b, Mode::Hidden), (&a, Mode::Visible)] {
            profile.personal = Arc::new(decode_rows(data).unwrap());
            assert_eq!(profile.get(ACTOR).modes[0], expected);
            assert_eq!(encode_profile(&profile), local);
        }
        let mut other = decode_profile(&local).unwrap();
        other.belt = false;
        other.modes = [Mode::ActiveSet; 4];
        other.personal = Arc::new(decode_rows(&a).unwrap());
        assert_eq!(
            other.get(ACTOR).modes,
            [
                Mode::Visible,
                Mode::ActiveSet,
                Mode::ActiveSet,
                Mode::ActiveSet
            ]
        );
        assert!(!other.get(ACTOR).belt);
    }
    #[test]
    fn refuse_malformed_or_duplicate_actor_data() {
        let data = save(Mode::Hidden);
        for bytes in [&data[..17], &[0u8; 18][..], &data.repeat(2), &[255; 18]] {
            assert!(decode_rows(bytes).is_err());
        }
        assert!(decode_profile(&[1, 0, 0]).is_err());
        assert!(encode_rows(&Rows::new()).is_none());
    }
    #[test]
    fn full_save_preserves_staged_choices_and_allows_replacement_and_removal() {
        const FIRST: &str = "00000000-0000-0000-0000-000000000001";
        let mut c = Config::default();
        c.world_enter(4, None);
        c.apply_world();
        c.save.loaded = true;
        c.actors.names.insert(ACTOR.into(), "New actor".into());
        let pref = Preference {
            belt: Some(true),
            ..Preference::default()
        };
        c.settings.personal = Arc::new((1..=MAX_ACTORS as u128).map(|id| (id, pref)).collect());
        let full = encode_rows(&c.settings.personal).unwrap();
        assert!(full.len() <= gatekit_sdk::STORAGE_SECTION_LIMIT);
        assert_eq!(decode_rows(&full).unwrap(), *c.settings.personal);
        let mut over = full;
        over.extend(save(Mode::Visible));
        assert!(over.len() > gatekit_sdk::STORAGE_SECTION_LIMIT);
        assert!(decode_rows(&over).is_err());

        let changed = Preference {
            belt: Some(false),
            ..pref
        };
        assert!(c.edit_actor(FIRST, changed));
        c.save.staged = Some(15);
        let accepted = c.settings.personal.clone();
        let revision = c.revision;
        assert!(!c.edit_actor(ACTOR, pref));
        assert!(Arc::ptr_eq(&accepted, &c.settings.personal));
        assert_eq!(c.revision, revision);
        assert_eq!(c.settings.choice(FIRST), changed);
        assert!(c.save.dirty);
        c.after_save(4, 15);
        assert!(c.save.published());

        assert!(c.edit_actor(FIRST, Preference::default()));
        assert!(c.edit_actor(ACTOR, pref));
        assert_eq!(c.settings.personal.len(), MAX_ACTORS);
        assert_eq!(c.settings.choice(ACTOR), pref);
        assert_eq!(c.settings.choice(FIRST), Preference::default());
        assert!(!c.save.published());
    }
    #[test]
    fn cancellation_stale_and_missing_publications_leave_edits_pending() {
        let mut c = Config::default();
        c.world_enter(4, None);
        c.apply_world();
        c.save = Save {
            loaded: true,
            dirty: true,
            staged: Some(15),
        };
        c.after_save(3, 15);
        c.after_save(4, 14);
        assert!(!c.save.published());
        c.after_save(4, 0);
        c.after_save(4, 15);
        assert!(!c.save.published());
        c.save.staged = Some(16);
        c.reset_all();
        c.after_save(4, 16);
        assert!(!c.save.published());
        c.save.staged = Some(17);
        c.after_save(4, 17);
        assert!(c.save.published());
        c.world_leave(4);
        assert!(!c.save.published());
    }
}
