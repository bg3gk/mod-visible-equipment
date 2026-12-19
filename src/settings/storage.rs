//! Oldest first on disk, both for campaigns and for actors in one campaign.
use super::*;
use crate::engine::profile::Preferences;
use std::io;

const MAGIC: &[u8; 8] = b"VEprefs\x01";
const LIMIT: usize = 2 << 20;
const CAMPAIGNS: usize = 4096;
const PEOPLE: usize = 65536;

type Entry = (u128, Preference);
#[derive(Default)]
pub(super) struct Book {
    campaigns: Vec<(u128, Vec<Entry>)>,
    count: usize,
    pub(super) touched: bool,
}
fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid VE preferences")
}
fn take<const N: usize>(bytes: &mut &[u8]) -> io::Result<[u8; N]> {
    let (head, rest) = bytes.split_first_chunk::<N>().ok_or_else(bad)?;
    *bytes = rest;
    Ok(*head)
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

impl Book {
    fn encode(&self, settings: &Settings) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(19 + 20 * self.campaigns.len() + 18 * self.count);
        bytes.extend(MAGIC);
        bytes.push(settings.motion as u8);
        let base = Preference {
            belt: Some(settings.belt),
            modes: settings.modes.map(Some),
        };
        bytes.extend(base.pack().to_le_bytes());
        bytes.extend((self.campaigns.len() as u32).to_le_bytes());
        for (campaign, rows) in &self.campaigns {
            bytes.extend(campaign.to_be_bytes());
            bytes.extend((rows.len() as u32).to_le_bytes());
            for (id, pref) in rows {
                bytes.extend(id.to_be_bytes());
                bytes.extend(pref.pack().to_le_bytes());
            }
        }
        bytes.extend(crc32fast::hash(&bytes).to_le_bytes());
        bytes
    }

    fn decode(data: &[u8]) -> io::Result<(Self, Settings)> {
        if !(19..=LIMIT).contains(&data.len()) {
            return Err(bad());
        }
        let (mut bytes, crc) = data.split_at(data.len() - 4);
        if crc32fast::hash(bytes).to_le_bytes() != crc || &take::<8>(&mut bytes)? != MAGIC {
            return Err(bad());
        }
        let motion = match take::<1>(&mut bytes)? {
            [1] => true,
            [0] => false,
            _ => return Err(bad()),
        };
        let base = Preference::unpack(u16::from_le_bytes(take(&mut bytes)?))?;
        if base.modes.contains(&None) {
            return Err(bad());
        }
        let settings = Settings {
            motion,
            belt: base.belt.ok_or_else(bad)?,
            modes: base.modes.map(Option::unwrap_or_default),
            ..Default::default()
        };
        let n = u32::from_le_bytes(take(&mut bytes)?) as usize;
        if n > CAMPAIGNS {
            return Err(bad());
        }
        let mut book = Self::default();
        let mut campaigns = BTreeSet::new();
        for _ in 0..n {
            let cid = u128::from_be_bytes(take(&mut bytes)?);
            let count = u32::from_le_bytes(take(&mut bytes)?) as usize;
            if cid == 0
                || !campaigns.insert(cid)
                || count == 0
                || count > PEOPLE - book.count
                || count > bytes.len() / 18
            {
                return Err(bad());
            }
            book.count += count;
            let mut actors = BTreeSet::new();
            let mut rows = Vec::with_capacity(count);
            for _ in 0..count {
                let id = u128::from_be_bytes(take(&mut bytes)?);
                let pref = Preference::unpack(u16::from_le_bytes(take(&mut bytes)?))?;
                if id == 0 || !actors.insert(id) || pref == Preference::default() {
                    return Err(bad());
                }
                rows.push((id, pref));
            }
            book.campaigns.push((cid, rows));
        }
        if !bytes.is_empty() {
            return Err(bad());
        }
        Ok((book, settings))
    }

    pub(super) fn open_campaign(&mut self, cid: u128) -> BTreeMap<u128, Preference> {
        let Some(i) = self.campaigns.iter().position(|c| c.0 == cid) else {
            return BTreeMap::new();
        };
        self.touched |= i + 1 != self.campaigns.len();
        let c = self.campaigns.remove(i);
        let active = c.1.iter().copied().collect();
        self.campaigns.push(c);
        active
    }
    pub(super) fn touch(&mut self, cid: u128, seen: &BTreeSet<u128>) {
        if let Some((_, rows)) = self.campaigns.last_mut().filter(|c| c.0 == cid) {
            let mut recent = Vec::new();
            rows.retain(|r| {
                if seen.contains(&r.0) {
                    recent.push(*r);
                    false
                } else {
                    // Only a move past an unseen actor changes the on-disk order.
                    self.touched |= !recent.is_empty();
                    true
                }
            });
            rows.extend(recent);
        }
    }
    fn remove(&mut self, i: usize) {
        self.count -= self.campaigns.remove(i).1.len();
    }
    pub(super) fn clear_campaign(&mut self, cid: u128) {
        if let Some(i) = self.campaigns.iter().position(|c| c.0 == cid) {
            self.remove(i)
        }
    }
    // The active campaign, when present, is always last.
    pub(super) fn put(
        &mut self,
        cid: u128,
        id: u128,
        pref: Preference,
        protected: &BTreeSet<u128>,
    ) -> Result<Option<u128>, ()> {
        if let Some((_, rows)) = self.campaigns.last_mut().filter(|c| c.0 == cid)
            && let Some(i) = rows.iter().position(|e| e.0 == id)
        {
            rows.remove(i);
            self.count -= 1;
            if rows.is_empty() {
                self.campaigns.pop();
            }
        }
        if pref == Preference::default() {
            return Ok(None);
        }
        let mut evicted = None;
        if self.campaigns.last().is_none_or(|c| c.0 != cid) && self.campaigns.len() == CAMPAIGNS {
            self.remove(0)
        }
        if self.count == PEOPLE {
            let (old, rows) = &mut self.campaigns[0];
            let i = if *old == cid {
                rows.iter()
                    .position(|e| !protected.contains(&e.0))
                    .ok_or(())?
            } else {
                0
            };
            let removed = rows.remove(i);
            if *old == cid {
                evicted = Some(removed.0)
            }
            self.count -= 1;
            if rows.is_empty() {
                self.campaigns.remove(0);
            }
        }
        if self.campaigns.last().is_none_or(|c| c.0 != cid) {
            self.campaigns.push((cid, Vec::new()))
        }
        self.campaigns.last_mut().ok_or(())?.1.push((id, pref));
        self.count += 1;
        Ok(evicted)
    }
}

pub(super) struct Storage(Preferences);
impl Storage {
    pub(super) fn load(home: &Path) -> io::Result<(Self, Book, Option<Settings>)> {
        let store = Preferences::open(home)?;
        let Some(bytes) = store.read(LIMIT)? else {
            return Ok((Self(store), Book::default(), None));
        };
        let (book, settings) = Book::decode(&bytes)?;
        Ok((Self(store), book, Some(settings)))
    }
    pub(super) fn write(&self, book: &mut Book, settings: &Settings) -> io::Result<()> {
        self.0.commit(&book.encode(settings), LIMIT)?;
        book.touched = false;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn check_ranged(
        bytes: &[u8],
        campaign: Option<&str>,
        actor: &str,
        expected: &str,
        effective: &str,
    ) {
        assert!(uuid(actor), "VE_ACTOR must be a character UUID");
        let (mut book, mut settings) = Book::decode(bytes).expect("invalid preferences sample");
        assert!(book.encode(&settings) == bytes, "sample did not round-trip");
        let (scope, selected) = match (campaign, book.campaigns.as_slice()) {
            (Some(id), _) => ("explicit", Some(key(id).expect("invalid VE_CAMPAIGN"))),
            (None, [(id, _)]) => ("sole", Some(*id)),
            (None, []) => ("empty", None),
            _ => panic!("multiple campaigns in sample, supply VE_CAMPAIGN"),
        };
        if let Some(cid) = selected {
            settings.personal = Arc::new(book.open_campaign(cid));
        }
        let raw = settings.choice(actor);
        let resolved = settings.get(actor);
        println!(
            "scope={scope} campaigns={} records={} selected_records={} profile={:?} belt={} motion={} raw={raw:?} effective={:?} effective_belt={}",
            book.campaigns.len(),
            book.count,
            settings.personal.len(),
            settings.modes,
            settings.belt,
            settings.motion,
            resolved.modes,
            resolved.belt
        );
        assert_eq!(
            raw.modes[2].map_or_else(|| "Default".to_owned(), |mode| format!("{mode:?}")),
            expected,
            "raw main ranged preference"
        );
        assert_eq!(
            format!("{:?}", resolved.modes[2]),
            effective,
            "effective main ranged mode"
        );
    }

    #[test]
    #[ignore = "requires an offline preferences.bin copy and expected main ranged choices"]
    fn saved_ranged_choice() {
        use std::{env, fs, io::Read, path::PathBuf};

        let sample =
            PathBuf::from(env::var_os("VE_PREFERENCES_SAMPLE").expect("VE_PREFERENCES_SAMPLE"));
        assert!(sample.is_absolute() && fs::symlink_metadata(&sample).unwrap().is_file());
        let mut bytes = Vec::new();
        fs::File::open(sample)
            .unwrap()
            .take((LIMIT + 1) as u64)
            .read_to_end(&mut bytes)
            .unwrap();
        let campaign =
            env::var_os("VE_CAMPAIGN").map(|id| id.into_string().expect("invalid VE_CAMPAIGN"));
        check_ranged(
            &bytes,
            campaign.as_deref(),
            &env::var("VE_ACTOR").expect("VE_ACTOR"),
            &env::var("VE_EXPECT_RANGED").expect("VE_EXPECT_RANGED"),
            &env::var("VE_EXPECT_EFFECTIVE").expect("VE_EXPECT_EFFECTIVE"),
        );
    }

    #[test]
    fn sample_distinguishes_explicit_default_and_character_scope() {
        let actor = "00000000-0000-0000-0000-000000000001";
        let campaign = "00000000-0000-0000-0000-000000000002";
        let other = "00000000-0000-0000-0000-000000000003";
        let settings = Settings::default();
        let mut book = Book::default();
        check_ranged(&book.encode(&settings), None, actor, "Default", "Visible");
        let mut pref = Preference::default();
        pref.cycle(2);
        book.put(2, 1, pref, &BTreeSet::new()).unwrap();
        let sample = book.encode(&settings);
        check_ranged(&sample, None, actor, "Visible", "Visible");
        check_ranged(&sample, Some(campaign), other, "Default", "Visible");
        pref.cycle(2);
        book.put(3, 1, pref, &BTreeSet::new()).unwrap();
        let sample = book.encode(&settings);
        check_ranged(&sample, Some(campaign), actor, "Visible", "Visible");
        check_ranged(&sample, Some(other), actor, "ActiveSet", "ActiveSet");
    }

    #[test]
    #[should_panic(expected = "multiple campaigns")]
    fn sample_with_two_campaigns_requires_an_explicit_identity() {
        let mut book = Book::default();
        let mut pref = Preference::default();
        pref.cycle(2);
        for cid in [1, 2] {
            book.put(cid, 1, pref, &BTreeSet::new()).unwrap();
        }
        check_ranged(
            &book.encode(&Settings::default()),
            None,
            "00000000-0000-0000-0000-000000000001",
            "Visible",
            "Visible",
        );
    }

    #[test]
    fn every_choice_roundtrips() {
        let mut count = 0;
        for bits in 0..=u16::MAX {
            if let Ok(pref) = Preference::unpack(bits) {
                assert_eq!(pref.pack(), bits);
                count += 1;
            }
        }
        assert_eq!(count, 1875);
    }
    #[test]
    fn full_file_and_corruption() {
        let p = Preference {
            belt: Some(true),
            ..Default::default()
        };
        let rows: Vec<_> = (1..=16).map(|id| (id, p)).collect();
        let mut b = Book {
            count: PEOPLE,
            campaigns: (1..=CAMPAIGNS as u128)
                .map(|id| (id, rows.clone()))
                .collect(),
            ..Default::default()
        };
        let mut data = b.encode(&Settings::default());
        assert_eq!(data.len(), 19 + CAMPAIGNS * 20 + PEOPLE * 18);
        assert!(data.len() < LIMIT);
        assert_eq!(Book::decode(&data).unwrap().0.count, PEOPLE);
        assert!(Book::decode(&data[..data.len() - 1]).is_err());
        data[90] ^= 1;
        assert!(Book::decode(&data).is_err());
        b.open_campaign(1);
        b.put(5000, 23, p, &BTreeSet::new()).unwrap();
        assert_eq!(b.campaigns[0].0, 3);
        assert_eq!(b.count, PEOPLE - 15);
    }
    #[test]
    #[ignore = "Synthetic worst-case preference file cost, run in release mode"]
    fn preference_cost() {
        use std::{hint::black_box, time::Instant};
        let p = Preference {
            belt: Some(false),
            ..Default::default()
        };
        let b = Book {
            count: PEOPLE,
            campaigns: vec![(1, (1..=PEOPLE as u128).map(|id| (id, p)).collect())],
            ..Default::default()
        };
        let settings = Settings::default();
        let data = b.encode(&settings);
        let start = Instant::now();
        for _ in 0..20 {
            black_box(b.encode(&settings));
        }
        let write = start.elapsed() / 20;
        let start = Instant::now();
        for _ in 0..20 {
            black_box(Book::decode(&data).unwrap());
        }
        eprintln!(
            "65536 actors: encode + CRC {write:?}, validated decode {:?} (no disk I/O)",
            start.elapsed() / 20
        );
    }
    #[test]
    fn a_protected_roster_keeps_overflow_temporary_until_an_eligible_row_exists() {
        let root = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("VE-preferences-capacity-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mut c = Config::default();
        c.load_profile(&root).unwrap();
        let pref = Preference {
            belt: Some(true),
            ..Default::default()
        };
        let rows = (1..=PEOPLE as u128).map(|id| (id, pref)).collect();
        c.book.campaigns.push((1, rows));
        c.book.count = PEOPLE;
        let campaign = "00000000-0000-0000-0000-000000000001";
        let editing = "00000000-0000-0000-0000-000000010000";
        let newcomer = "00000000-0000-0000-0000-000000010001";
        assert!(c.world_enter(1, Some(campaign.into())));
        c.apply_world();
        c.actors.names.insert(newcomer.into(), "New".into());
        c.protected = (1..PEOPLE as u128).collect();
        c.select(editing);
        assert!(c.edit_actor(newcomer, pref));
        assert_eq!(c.settings.choice(editing), pref);
        assert_eq!(c.settings.choice(newcomer), pref);
        c.changed();
        assert!(c.persistent() && c.personal_persistent(editing));
        assert!(!c.personal_persistent(newcomer));
        assert!(!c.personal_persistent(""));
        c.select("");
        assert!(c.edit_actor(newcomer, pref));
        assert!(c.personal_persistent(newcomer));
        assert_eq!(c.settings.choice(editing), Preference::default());
        c.load_profile(&root).unwrap();
        assert!(c.world_enter(2, Some(campaign.into())));
        c.apply_world();
        assert_eq!(c.settings.choice(newcomer), pref);
        assert_eq!(c.settings.choice(editing), Preference::default());
        assert_eq!(c.book.count, PEOPLE);
        c.unload();
        std::fs::remove_file(root.join("preferences.bin")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn protected_and_recent_actors_survive() {
        let p = Preference {
            belt: Some(false),
            ..Default::default()
        };
        let mut b = Book {
            count: PEOPLE,
            campaigns: vec![(1, (1..=PEOPLE as u128).map(|id| (id, p)).collect())],
            ..Default::default()
        };
        b.touch(1, &[PEOPLE as u128].into());
        assert!(!b.touched);
        b.touch(1, &[1].into());
        assert!(b.touched);
        assert_eq!(b.put(1, 90000, p, &[2].into()), Ok(Some(3)));
        let all = b.campaigns[0].1.iter().map(|e| e.0).collect();
        assert!(b.put(1, 90001, p, &all).is_err());
        assert_eq!(b.count, PEOPLE);
    }
}
