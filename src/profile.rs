//! The package profile directory supplied by GateKit is the only writable location.
#![forbid(unsafe_code)]
use crate::{engine::profile as native, settings::config};
pub(crate) use native::directory;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};
const LIMIT: u64 = 1024 * 1024;
const PENDING: usize = 32 * 1024;

struct Journal {
    writer: Option<Writer>,
    path: Option<Arc<Path>>,
    pending: String,
    closed: bool,
}
static JOURNAL: Mutex<Journal> = Mutex::new(Journal {
    writer: None,
    path: None,
    pending: String::new(),
    closed: false,
});

pub(crate) fn home() -> Option<Arc<Path>> {
    JOURNAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .path
        .clone()
}
/// READY may finish reading the packages after shutdown.
pub(crate) fn if_selected(expected: Option<&Arc<Path>>, publish: impl FnOnce()) {
    let active = JOURNAL.lock().unwrap_or_else(|e| e.into_inner());
    if active.matches(expected) {
        publish();
    }
}

pub(crate) fn log_selected(expected: Option<&Arc<Path>>, text: String) {
    let mut active = JOURNAL.lock().unwrap_or_else(|e| e.into_inner());
    if active.matches(expected) {
        let _ = active.append(native::ticks(), &text);
    }
}
pub fn log(text: impl AsRef<str>) {
    let mut j = JOURNAL.lock().unwrap_or_else(|e| e.into_inner());
    if !j.closed {
        let _ = j.append(native::ticks(), text.as_ref());
    }
}
/// Only the serialized client update opens a batch. Keep the existing
/// journal lock per message so concurrent producers retain their order.
#[cfg(feature = "fx-trace")]
pub(crate) struct TraceBatch;

#[cfg(feature = "fx-trace")]
pub(crate) fn trace_batch() -> TraceBatch {
    let mut journal = JOURNAL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(writer) = journal.writer.as_mut() {
        writer.batch = Some(String::new());
    }
    TraceBatch
}

#[cfg(feature = "fx-trace")]
impl Drop for TraceBatch {
    fn drop(&mut self) {
        JOURNAL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .finish_batch();
    }
}

struct Writer {
    #[cfg(feature = "fx-trace")]
    batch: Option<String>,
    disk: native::Journal,
    run: u128,
    segment: u64,
    missed: u64,
}

impl Writer {
    fn new(home: &Path) -> io::Result<Self> {
        let run = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let disk = native::Journal::open(home)?;
        let segment = match disk.rotate() {
            Ok(()) => 1,
            Err(error) if native::Journal::sharing_violation(&error) => 0,
            Err(error) => return Err(error),
        };
        Ok(Self {
            #[cfg(feature = "fx-trace")]
            batch: None,
            disk,
            run,
            segment,
            missed: 0,
        })
    }

    fn header(&self, now: u64) -> String {
        format!(
            "{now} Journal run={}-{} segment={}\n",
            std::process::id(),
            self.run,
            self.segment
        )
    }

    fn acquire(&mut self, bytes: usize) -> io::Result<(fs::File, bool)> {
        if self.segment == 0 {
            self.disk.rotate()?;
            self.segment = 1;
        }
        let mut file = self.disk.append()?;
        let size = file.metadata()?.len();
        if size == 0 || size.saturating_add(bytes as u64) <= LIMIT {
            return Ok((file, size == 0));
        }
        drop(file);
        self.disk.rotate()?;
        self.segment += 1;
        file = self.disk.append()?;
        if file.metadata()?.len() != 0 {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok((file, true))
    }

    fn append(&mut self, now: u64, pending: &mut String, mut line: String) -> io::Result<()> {
        let records = if cfg!(feature = "fx-trace") {
            line.lines().count() as u64
        } else {
            1
        };
        if self.missed != 0 {
            line.insert_str(
                0,
                &format!("{now} Journal dropped records={}\n", self.missed),
            );
        }
        let bytes = line.len() + pending.len();
        let (mut file, first) = match self.acquire(bytes) {
            Ok(file) => file,
            // A reader can temporarily disallow writes. No bytes have been
            // submitted yet. Preserve the original timestamps and flush on
            // the next message, with no waiting on a game thread.
            Err(e)
                if self.missed == 0
                    && bytes <= PENDING
                    && native::Journal::sharing_violation(&e) =>
            {
                pending.push_str(&line);
                return Ok(());
            }
            Err(e) => {
                self.missed = self.missed.saturating_add(records);
                return Err(e);
            }
        };
        line.insert_str(0, pending);
        pending.clear();
        if first {
            let header = self.header(now);
            if header.len() + line.len() > LIMIT as usize {
                line = format!("{now} Journal oversized bytes={}\n", line.len());
            }
            line.insert_str(0, &header);
        }
        // A partial write must never be replayed as another complete record.
        if let Err(e) = file.write_all(line.as_bytes()) {
            self.missed = self.missed.saturating_add(line.lines().count() as u64);
            return Err(e);
        }
        self.missed = 0;
        Ok(())
    }
}

impl Journal {
    fn matches(&self, expected: Option<&Arc<Path>>) -> bool {
        match (self.path.as_ref(), expected) {
            (Some(current), Some(expected)) => Arc::ptr_eq(current, expected),
            (None, None) => true,
            _ => false,
        }
    }

    #[cfg(feature = "fx-trace")]
    fn finish_batch(&mut self) {
        if let Some(writer) = self.writer.as_mut()
            && let Some(lines) = writer.batch.take()
            && !lines.is_empty()
        {
            let _ = writer.append(native::ticks(), &mut self.pending, lines);
        }
    }

    fn select(&mut self, path: Option<PathBuf>) {
        #[cfg(feature = "fx-trace")]
        self.finish_batch();
        if self.path.is_some() {
            // Drain any messages held for a reader into the original
            // directory. A continuing lock must not redirect them.
            let _ = self.append(native::ticks(), "Journal closed");
            self.pending.clear();
        }
        self.writer = path.as_deref().and_then(|p| Writer::new(p).ok());
        self.path = path.map(Arc::from);
        // After detaching, never forward transient logs to another profile.
        self.closed = self.writer.is_none();
    }

    fn append(&mut self, now: u64, text: &str) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        let line = if text.len() >= LIMIT as usize {
            format!("{now} Journal oversized bytes={}\n", text.len())
        } else {
            format!("{now} {text}\n")
        };
        let Some(writer) = self.writer.as_mut() else {
            if self.pending.len().saturating_add(line.len()) <= PENDING {
                self.pending.push_str(&line);
            }
            return Ok(());
        };
        #[cfg(feature = "fx-trace")]
        if let Some(batch) = writer.batch.as_mut() {
            if batch.len() + line.len() <= PENDING {
                batch.push_str(&line);
                return Ok(());
            }
            // Keep records whole and never combine two batches on overflow.
            if !batch.is_empty() {
                let lines = std::mem::take(batch);
                let _ = writer.append(now, &mut self.pending, lines);
            }
            if line.len() <= PENDING {
                writer.batch = Some(line);
                return Ok(());
            }
        }
        writer.append(now, &mut self.pending, line)
    }
}

pub(crate) fn shutdown() {
    let mut cfg = config();
    cfg.unload();
    JOURNAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .select(None);
    crate::equipment::reload_rules();
}

/// GateKit fixes the package home for the lifetime of this client.
pub fn activate(path: PathBuf) {
    let _ = fs::create_dir(path.join("BeltRules"));
    let loaded = config().load_profile(&path);
    JOURNAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .select(Some(path));
    log("GateKit profile selected");
    if let Err(e) = loaded {
        log(format!("Preferences unavailable. Temporary settings: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn journal(name: &str) -> (PathBuf, Journal) {
        let root = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("VE-{name}-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        (
            root,
            Journal {
                writer: None,
                path: None,
                pending: String::new(),
                closed: false,
            },
        )
    }

    #[cfg(feature = "fx-trace")]
    #[test]
    fn ordered_batches_flush_on_capacity_and_profile_change() {
        let (root, mut j) = journal("batch");
        let file = root.join("client.log");
        j.select(Some(root.clone()));
        j.writer.as_mut().unwrap().batch = Some(String::new());
        j.append(1, "first").unwrap();
        j.append(2, "second").unwrap();
        assert!(!file.exists());
        let long = "x".repeat(PENDING - 3);
        j.append(3, &long).unwrap();
        assert!(
            fs::read_to_string(&file)
                .unwrap()
                .ends_with("1 first\n2 second\n")
        );
        j.select(None);
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(text.lines().nth(3), Some(format!("3 {long}").as_str()));
        assert!(text.ends_with("Journal closed\n"));
        fs::remove_file(file).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn each_launch_preserves_the_previous_complete_or_interrupted_journal() {
        let (root, mut j) = journal("interrupted");
        let path = root.join("client.log");
        let previous = root.join("previous.log");
        let mut earlier = None;
        for prior in [
            &b"9 \xce"[..],
            b"100 ready\n120 partial record\x00\x00\x00",
            b"90 complete\n",
        ] {
            fs::write(&path, prior).unwrap();
            j.select(Some(root.clone()));
            assert!(!j.matches(earlier.as_ref()));
            earlier = j.path.clone();
            assert!(j.matches(earlier.as_ref()));
            j.append(1, "started").unwrap();
            assert_eq!(fs::read(&previous).unwrap(), prior);
            let text = fs::read_to_string(&path).unwrap();
            assert!(
                text.starts_with("1 Journal run=") && text.ends_with(" segment=1\n1 started\n")
            );
            j.select(None);
            assert!(!j.matches(earlier.as_ref()));
        }
        fs::remove_file(previous).unwrap();
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn rotation_preserves_utf16_names_at_every_word_alignment() {
        let (root, _) = journal("unicode");
        for length in 1..=size_of::<usize>() / size_of::<u16>() {
            let dir = root.join("é".repeat(length));
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("client.log"), "first").unwrap();
            drop(Writer::new(&dir).unwrap());
            assert_eq!(fs::read(dir.join("previous.log")).unwrap(), b"first");
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
            fs::remove_file(dir.join("previous.log")).unwrap();
            fs::remove_dir(dir).unwrap();
        }
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn repeated_rotation_keeps_two_whole_segments_and_never_closes_the_writer() {
        let (root, mut j) = journal("rotate");
        let path = root.join("client.log");
        let previous = root.join("previous.log");
        j.append(1, &"x".repeat(32768)).unwrap();
        assert!(j.pending.is_empty());
        j.append(2, "ready").unwrap();
        j.select(Some(root.clone()));
        j.append(3, "started").unwrap();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .ends_with("2 ready\n3 started\n")
        );
        assert!(!previous.exists());
        let run = j.writer.as_ref().unwrap().run;
        // Use the exact boundary, then force a rollover with a multibyte character.
        for segment in 1..=3 {
            let size = fs::metadata(&path).unwrap().len();
            j.append(4, &"x".repeat((LIMIT - size) as usize - 3))
                .unwrap();
            assert_eq!(fs::metadata(&path).unwrap().len(), LIMIT);
            let bytes = fs::read(&path).unwrap();
            j.append(5, "é").unwrap();
            assert_eq!(fs::read(&previous).unwrap(), bytes);
            let text = fs::read_to_string(&path).unwrap();
            assert!(text.ends_with(&format!("-{run} segment={}\n5 é\n", segment + 1)));
        }
        j.append(6, &"x".repeat(LIMIT as usize)).unwrap();
        j.append(7, "continues").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("Journal oversized") && text.ends_with("7 continues\n"));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        j.select(None);
        j.append(8, "detached").unwrap();
        assert!(j.pending.is_empty());
        fs::remove_file(previous).unwrap();
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn links_and_sharing_violations_preserve_both_segments_and_report_dropped_records() {
        let (root, mut j) = journal("protected");
        let path = root.join("client.log");
        let previous = root.join("previous.log");
        let other = root.join("other");
        fs::write(&other, "unrelated").unwrap();
        fs::hard_link(&other, &path).unwrap();
        assert!(Writer::new(&root).is_err());
        fs::remove_file(&path).unwrap();
        j.select(Some(root.clone()));
        fs::hard_link(&other, &path).unwrap();
        assert!(j.append(1, "unsafe").is_err());
        assert_eq!(fs::read(&other).unwrap(), b"unrelated");
        fs::remove_file(&path).unwrap();
        j.append(2, "start").unwrap();
        let size = fs::metadata(&path).unwrap().len();
        j.append(3, &"x".repeat((LIMIT - size) as usize - 3))
            .unwrap();
        fs::hard_link(&other, &previous).unwrap();
        let saved = fs::read(&path).unwrap();
        assert!(j.append(4, "collision").is_err());
        assert_eq!(fs::read(&previous).unwrap(), b"unrelated");
        fs::remove_file(&previous).unwrap();
        fs::write(&previous, "previous").unwrap();
        let guard = native::blocking_reader(&previous).unwrap();
        assert!(j.append(5, "locked").is_err());
        assert_eq!(fs::read(&path).unwrap(), saved);
        assert_eq!(fs::read(&previous).unwrap(), b"previous");
        drop(guard);
        j.append(6, "continued").unwrap();
        assert_eq!(fs::read(&previous).unwrap(), saved);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .ends_with("6 Journal dropped records=2\n6 continued\n")
        );
        assert_eq!(fs::read(&other).unwrap(), b"unrelated");
        j.select(None);
        fs::remove_file(other).unwrap();
        fs::remove_file(previous).unwrap();
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn temporary_read_locks_preserve_launch_and_in_session_records_in_order() {
        let (root, mut j) = journal("reader");
        let active = root.join("client.log");
        let previous = root.join("previous.log");
        fs::write(&active, b"prior\n").unwrap();
        let reader = native::blocking_reader(&active).unwrap();
        j.select(Some(root.clone()));
        j.append(1, "selected").unwrap();
        assert_eq!(j.pending, "1 selected\n");
        assert_eq!(fs::read(&active).unwrap(), b"prior\n");
        drop(reader);
        j.append(2, "loaded").unwrap();
        assert_eq!(fs::read(&previous).unwrap(), b"prior\n");
        let reader = native::blocking_reader(&active).unwrap();
        for now in 3..=5 {
            j.append(now, "held").unwrap();
        }
        assert_eq!(j.pending, "3 held\n4 held\n5 held\n");
        drop(reader);
        j.append(6, "done").unwrap();
        let trace = fs::read_to_string(&active).unwrap();
        assert_eq!(trace.lines().count(), 7);
        assert!(
            trace.ends_with(" segment=1\n1 selected\n2 loaded\n3 held\n4 held\n5 held\n6 done\n")
        );
        assert!(j.pending.is_empty());

        // Overflow explicitly marks the gap. No later records can pass
        // the first missing one while the reader still blocks the writer.
        let reader = native::blocking_reader(&active).unwrap();
        j.append(7, &"x".repeat(PENDING - 3)).unwrap();
        assert!(j.append(8, "does not fit").is_err());
        assert!(j.append(9, "missed").is_err());
        assert_eq!(j.pending.len(), PENDING);
        drop(reader);
        j.append(10, "last").unwrap();
        let trace = fs::read_to_string(&active).unwrap();
        assert!(trace.ends_with("\n10 Journal dropped records=2\n10 last\n"));
        j.select(None);
        fs::remove_file(previous).unwrap();
        fs::remove_file(active).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn switching_profiles_never_forwards_a_blocked_readers_backlog() {
        let (root, mut j) = journal("switch");
        let a = root.join("a");
        let b = root.join("b");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let first = a.join("client.log");
        let next = b.join("client.log");
        j.select(Some(a.clone()));
        j.append(1, "first").unwrap();
        let reader = native::blocking_reader(&first).unwrap();
        j.append(2, "only in a").unwrap();
        drop(reader);
        j.select(Some(b.clone()));
        j.append(3, "second").unwrap();
        let old = fs::read_to_string(&first).unwrap();
        assert!(old.contains("2 only in a\n") && old.ends_with("Journal closed\n"));
        let reader = native::blocking_reader(&next).unwrap();
        j.append(4, "only in b").unwrap();
        j.select(Some(a.clone()));
        drop(reader);
        j.append(5, "back").unwrap();
        assert!(j.pending.is_empty());
        assert_eq!(fs::read_to_string(a.join("previous.log")).unwrap(), old);
        let current = fs::read_to_string(&first).unwrap();
        let other = fs::read_to_string(&next).unwrap();
        assert!(current.ends_with("5 back\n") && !current.contains("only in b"));
        assert!(other.ends_with("3 second\n") && !other.contains("only in a"));
        j.select(None);
        fs::remove_file(a.join("previous.log")).unwrap();
        fs::remove_file(first).unwrap();
        fs::remove_file(next).unwrap();
        fs::remove_dir(a).unwrap();
        fs::remove_dir(b).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn unload_releases_both_the_preference_owner_and_journal_pin_while_process_is_alive() {
        let (root, mut j) = journal("close");
        let mut config = crate::settings::Config::default();
        config.load_profile(&root).unwrap();
        j.select(Some(root.clone()));
        assert!(native::Preferences::open(&root).is_err());
        config.unload();
        j.select(None);
        assert!(!root.join("preferences.lock").exists());
        drop(native::Preferences::open(&root).unwrap());
        let log = root.join("client.log");
        assert!(
            fs::read_to_string(&log)
                .unwrap()
                .ends_with("Journal closed\n")
        );
        fs::remove_file(log).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
