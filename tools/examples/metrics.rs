//! Analyse a single VE session. The log may contain several worlds after reloads.
//! A stable interval needs both sets of counters from the same world.
use std::{env, fs, process::ExitCode};

fn number(line: &str, name: &str) -> Option<u64> {
    let mut fields = line.split_ascii_whitespace().filter_map(|s| {
        let (key, value) = s.split_once('=')?;
        (key == name).then_some(value)
    });
    let parsed = fields.next()?.parse().ok()?;
    fields.next().is_none().then_some(parsed)
}

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
struct Fits {
    layouts: u64,
    belt_mounts: u64,
    belt_contacts: u64,
    initial: u64,
    recovered: u64,
    late: u64,
    unchanged: u64,
    revoked: u64,
    peak_us: u64,
}

impl Fits {
    fn sample(line: &str, previous: Self) -> Option<Self> {
        let count = |name, prior| number(line, name).filter(|&n| n >= prior);
        let s = Self {
            layouts: count("fits", previous.layouts)?,
            belt_mounts: count("belt_fits", previous.belt_mounts)?,
            belt_contacts: count("belt_contacts", previous.belt_contacts)?,
            initial: count("initial", previous.initial)?,
            recovered: count("recovered", previous.recovered)?,
            late: count("late", previous.late)?,
            unchanged: count("unchanged", previous.unchanged)?,
            revoked: count("revoked", previous.revoked)?,
            peak_us: count("max_fit_us", previous.peak_us)?,
        };
        let contacts = s.belt_contacts - previous.belt_contacts;
        let belt = s.belt_mounts - previous.belt_mounts;
        let passes =
            (s.initial - previous.initial).checked_add(s.recovered - previous.recovered)?;
        (contacts <= belt && passes <= belt.checked_add(s.layouts - previous.layouts)?).then_some(s)
    }
}

#[derive(Default, Debug)]
struct Report {
    intervals: u64,
    worlds: Vec<Fits>,
    draw_hits: u64,
    rejected_faces: u64,
    partial_draws: u64,
    two_stream_draws: u64,
}

fn analyse(log: &str) -> Option<Report> {
    let mut report = Report::default();
    let mut last = None;
    let mut inventory = None;
    for line in log.lines() {
        let Some((_, message)) = line.split_once(' ') else {
            continue;
        };
        if message.starts_with("Belt frame=") {
            inventory = Some((
                number(line, "frame")?,
                number(line, "owners")?,
                number(line, "snapshots")?,
            ));
        } else if message.starts_with("Equipment frame=") {
            let frame = number(line, "frame")?;
            if frame == 1 {
                last = None;
                inventory = None;
                report.worlds.push(Fits::default());
            }
            let totals = report.worlds.last_mut()?;
            *totals = Fits::sample(line, *totals)?;
            let Some((n, owners, snapshots)) = inventory.take() else {
                continue;
            };
            if n != frame || owners == 0 {
                last = None;
                continue;
            }
            let counters = (owners, snapshots, *totals);
            if let Some((previous, old)) = last
                && frame.checked_sub(previous) == Some(360)
                && counters == old
                && snapshots > 0
                && totals.layouts > 0
                && totals.belt_mounts > 0
                && (totals.initial > 0 || totals.recovered > 0)
            {
                report.intervals += 1;
            }
            last = Some((frame, counters));
        } else if message.starts_with("Shield draw ranges ") {
            report.draw_hits += number(line, "hits")?;
            report.rejected_faces += number(line, "rejected_faces")?;
            report.partial_draws += number(line, "partial_draws")?;
            report.two_stream_draws += number(line, "two_stream_draws")?;
        }
    }
    report
        .worlds
        .iter()
        .any(|s| s.peak_us > 0)
        .then_some(report)
}

fn main() -> ExitCode {
    let mut paths = Vec::new();
    let mut stable = false;
    for arg in env::args_os().skip(1) {
        if arg == "--stable" {
            stable = true
        } else {
            paths.push(arg)
        }
    }
    if paths.is_empty() {
        eprintln!("Usage: metrics [--stable] client.log ...");
        return ExitCode::FAILURE;
    }
    let mut ok = true;
    for path in paths {
        let Some(r) = fs::read_to_string(&path).ok().and_then(|s| analyse(&s)) else {
            eprintln!("{path:?}: incomplete or unreadable log");
            ok = false;
            continue;
        };
        println!("{path:?} {r:?}");
        ok &= r.worlds.iter().all(|s| s.peak_us <= 300_000 && s.late == 0)
            && (!stable || r.intervals > 0);
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[test]
fn counts_real_fragment_submissions_separately() {
    let log = "0 Equipment frame=1 max_fit_us=271200 late=0 fits=2 belt_fits=4 belt_contacts=2 initial=1 recovered=1 unchanged=0 revoked=0\n\
        1 Shield draw ranges plans=2 hits=3 rejected_faces=0 partial_draws=2 two_stream_draws=1 source_faces=1878\n";
    let report = analyse(log).unwrap();
    assert_eq!(
        (
            report.draw_hits,
            report.partial_draws,
            report.two_stream_draws
        ),
        (3, 2, 1)
    );
}

#[test]
fn no_cross_world_intervals() {
    let start = "0 Equipment frame=1 fits=1 belt_fits=0 max_fit_us=120 late=0 initial=1 recovered=0 unchanged=0 revoked=0 belt_contacts=0\n";
    let at = |n| {
        format!(
            "1 Belt frame={n} owners=1 snapshots=1\n1 Equipment frame={n} fits=1 belt_fits=2 max_fit_us=120 late=0 initial=1 recovered=0 unchanged=0 revoked=0 belt_contacts=0\n"
        )
    };
    let prefix = start.to_owned() + &at(360);
    assert_eq!(analyse(&(prefix.clone() + &at(720))).unwrap().intervals, 1);
    for (before, after) in [
        ("belt_fits=2", "belt_fits=0"),
        ("snapshots=1", "snapshots=0"),
        ("owners=1", "owners=0"),
    ] {
        let log = (prefix.clone() + &at(720)).replace(before, after);
        assert_eq!(analyse(&log).unwrap().intervals, 0);
    }
    for (before, after) in [
        ("belt_fits=2", "belt_fits=3"),
        ("snapshots=1", "snapshots=2"),
        ("fits=1 ", "fits=2 "),
        ("revoked=0", "revoked=1"),
        ("unchanged=0", "unchanged=1"),
    ] {
        let log = prefix.clone() + &at(720).replace(before, after);
        assert_eq!(analyse(&log).unwrap().intervals, 0);
    }
    assert_eq!(analyse(&(prefix + start + &at(720))).unwrap().intervals, 0);
    assert!(analyse("").is_none());
}

#[test]
fn count_each_world_once_and_reject_inconsistent_measurements() {
    let start = "0 Equipment frame=1 fits=1 belt_fits=2 max_fit_us=300000 late=1 initial=1 recovered=0 unchanged=1 revoked=0 belt_contacts=0\n";
    let pass = "1 Equipment frame=30 fits=2 belt_fits=4 max_fit_us=300000 late=1 initial=1 recovered=1 unchanged=1 revoked=1 belt_contacts=2\n";
    let end = pass.replace("frame=30", "frame=120");
    let log = format!("{start}{pass}{end}{start}");
    let r = analyse(&log).unwrap();
    assert_eq!(r.worlds.len(), 2);
    let a = r.worlds[0];
    assert_eq!((a.layouts, a.belt_mounts, a.belt_contacts), (2, 4, 2));
    assert_eq!(
        (a.initial, a.recovered, a.late, a.unchanged, a.revoked),
        (1, 1, 1, 1, 1)
    );
    assert_eq!(r.worlds[1].recovered, 0);
    assert!(analyse(pass).is_none());
    for (key, replacement) in [
        ("fits=2 ", "fits=0 "),
        ("recovered=1", ""),
        ("recovered=1", "recovered=1 recovered=2"),
        ("initial=1", "initial=8"),
        ("belt_contacts=2", "belt_contacts=3"),
        ("late=1", "late=0"),
    ] {
        let log = format!("{start}{}", pass.replace(key, replacement));
        assert!(analyse(&log).is_none(), "{key}");
    }
}
