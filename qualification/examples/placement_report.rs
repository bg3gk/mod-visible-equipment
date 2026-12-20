//! Validate and summarize placement_scale JSONL. Supply one run of 1–20 rounds
//! per configuration and optionally one fresh run per cold edit.
//! Use `--live DRIVER.jsonl DEV.jsonl CLEARANCE.json` for the three shield
//! replacements observed with a fit subscription and socket readbacks.

#[path = "placement_report/live.rs"]
mod live;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, env, fs, path::Path};

const EDITS: [&str; 6] = ["cold", "warm", "local", "shared", "broad", "restore"];
type Samples = BTreeMap<(usize, usize, bool, usize), Vec<[u64; 7]>>;

#[derive(Deserialize)]
struct Guest {
    id: String,
    fresh: bool,
    package_sha256: String,
    wasm_sha256: String,
    response_sha256: String,
}

#[derive(Deserialize)]
struct Stamps {
    save_start: u64,
    saved: u64,
    built: u64,
    packaged: u64,
    loaded: u64,
    first_offline_answer: u64,
    verified: u64,
}

#[derive(Deserialize)]
struct Row {
    files: usize,
    parts: usize,
    cold: bool,
    step: usize,
    edit: String,
    folder: String,
    written: usize,
    shield_mm: usize,
    checks: usize,
    guests: Vec<Guest>,
    qpc_100ns: Stamps,
}

// placement.adjust v1 has a 36-byte correction. Both answers preserve the
// identity rotation and unit scale, only the active one moves Z by 4 cm.
fn answer(active: bool) -> String {
    let mut wire = [0; 36];
    if active {
        wire[0] = 1;
        wire[12..16].copy_from_slice(&0.04_f32.to_le_bytes());
    }
    wire[28..32].copy_from_slice(&1_f32.to_le_bytes());
    wire[32..].copy_from_slice(&1_f32.to_le_bytes());
    format!("{:x}", Sha256::digest(wire))
}

fn sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Row {
    fn validate(&self, step: usize, edit: &str, prior: Option<&Self>) -> Result<[u64; 7], String> {
        let (n, p) = (self.files, self.parts);
        if !matches!(n, 100 | 200)
            || !matches!(p, 1 | 5)
            || self.guests.len() != p
            || self.checks != (n + 2) * p
            || prior.is_some_and(|r| (r.files, r.parts) != (n, p))
        {
            return Err("invalid layout or check count".into());
        }
        if self.step != step
            || self.cold != (step == 0)
            || self.edit != edit
            || self.folder != format!("packages/{step:03}-{edit}")
        {
            return Err(format!("expected step {step} ({edit})"));
        }
        let written = match edit {
            "local" | "shared" => 1,
            "broad" => n - p - 1,
            "restore" => n - p,
            _ => 0,
        };
        let active = matches!(edit, "local" | "broad") || (self.cold && edit == "shared");
        if self.written != written || self.shield_mm != usize::from(active) * 40 {
            return Err("unexpected edit size or shield offset".into());
        }
        for (part, guest) in self.guests.iter().enumerate() {
            let reused = !self.cold && (edit == "warm" || (edit == "local" && part != 0));
            if guest.id != format!("example/scale-{part}")
                || guest.fresh != reused
                || !sha256(&guest.package_sha256)
                || !sha256(&guest.wasm_sha256)
                || guest.response_sha256 != answer(active && part == 0)
            {
                return Err(format!("invalid guest or response at part {part}"));
            }
            if let Some(old) = prior.map(|r| &r.guests[part])
                && ((guest.package_sha256 == old.package_sha256) != reused
                    || (guest.wasm_sha256 == old.wasm_sha256) != reused)
            {
                return Err(format!("unexpected package or Wasm change at part {part}"));
            }
        }
        let t = &self.qpc_100ns;
        let times = [
            t.save_start,
            t.saved,
            t.built,
            t.packaged,
            t.loaded,
            t.first_offline_answer,
            t.verified,
        ];
        if t.save_start == 0
            || !times.is_sorted()
            || prior.is_some_and(|r| r.qpc_100ns.verified > t.save_start)
        {
            return Err("missing or nonmonotonic timestamps".into());
        }
        let mut result = [0; 7];
        for (delta, pair) in result.iter_mut().zip(times.windows(2)) {
            *delta = pair[1] - pair[0];
        }
        result[6] = t.first_offline_answer - t.save_start;
        Ok(result)
    }
}

fn collect(input: &str, samples: &mut Samples) -> Result<Vec<Row>, String> {
    let rows = input
        .strip_prefix('\u{feff}')
        .unwrap_or(input)
        .lines()
        .enumerate()
        .map(|(i, line)| {
            serde_json::from_str::<Row>(line).map_err(|e| format!("line {} {e}", i + 1))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let start = match rows.as_slice() {
        [row] if matches!(row.edit.as_str(), "local" | "shared" | "broad") => {
            EDITS.iter().position(|&name| name == row.edit).unwrap()
        }
        [_, rest @ ..] if (5..=100).contains(&rest.len()) && rest.len().is_multiple_of(5) => 0,
        _ => return Err("expected a cold build and 1–20 full rounds or a single cold edit".into()),
    };
    let config = (rows[0].files, rows[0].parts);
    if samples.contains_key(&(config.0, config.1, false, start)) {
        return Err("duplicate run for this configuration and edit".into());
    }
    let mut prior = None;
    for (i, row) in rows.iter().enumerate() {
        let edit = if i == 0 { start } else { 1 + (i - 1) % 5 };
        let durations = row
            .validate(i, EDITS[edit], prior)
            .map_err(|e| format!("line {} {e}", i + 1))?;
        samples
            .entry((row.files, row.parts, !row.cold, edit))
            .or_default()
            .push(durations);
        prior = Some(row);
    }
    Ok(rows)
}

fn ms(ticks: u64) -> f64 {
    ticks as f64 / 10_000.
}

fn stats_ms(rows: &[[u64; 7]], column: usize) -> (f64, f64, f64) {
    let mut times: Vec<_> = rows.iter().map(|r| r[column]).collect();
    times.sort_unstable();
    let n = times.len();
    let median = (ms(times[(n - 1) / 2]) + ms(times[n / 2])) / 2.;
    (median, ms(times[0]), ms(times[n - 1]))
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.first().is_some_and(|s| s == "--live") {
        return live::run(&args[1..]);
    }
    let mut samples = Samples::new();
    for file in args {
        let path = Path::new(&file);
        fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|text| collect(&text, &mut samples))
            .map_err(|e| format!("{} {e}", path.display()))?;
    }
    if samples.is_empty() {
        return Err("usage: placement_report RUN.jsonl [RUN.jsonl ...]".into());
    }
    println!(
        "Offline Wasm medians in ms. First measures save start through the first checked answer. Remaining checks follow that answer."
    );
    println!(
        "\n| Files | Guests | Cache | Edit | n | Save | Build | Package | Load | Answer | Remaining checks | First | First min..max |"
    );
    println!("|---:|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for ((files, parts, warm, edit), rows) in samples {
        let cache = if warm { "warm" } else { "cold" };
        let name = match EDITS[edit] {
            "cold" => "initial",
            "warm" => "unchanged",
            name => name,
        };
        let n = rows.len();
        print!("| {files} | {parts} | {cache} | {name} | {n} |");
        for column in 0..6 {
            print!(" {:.3} |", stats_ms(&rows, column).0);
        }
        let (first, min, max) = stats_ms(&rows, 6);
        println!(" {first:.3} | {min:.3}..{max:.3} |");
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    if let Err(e) = run() {
        eprintln!("{e}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_uses_both_middle_measurements_for_even_runs() {
        let rows = [[20_000; 7], [50_000; 7], [10_000; 7], [30_000; 7]];
        assert_eq!(stats_ms(&rows, 6), (2.5, 1., 5.));
        assert_eq!(stats_ms(&rows[..3], 6), (2., 1., 5.));
    }

    #[test]
    fn cold_shared_edit_applies_only_in_first_guest() {
        let guests: Vec<_> = (0..5)
            .map(|i| {
                serde_json::json!({
                    "id": format!("example/scale-{i}"), "fresh":false,
                    "package_sha256":"a".repeat(64),"wasm_sha256":"b".repeat(64),
                    "response_sha256":answer(i==0)
                })
            })
            .collect();
        let mut row: Row = serde_json::from_value(serde_json::json!({
            "files":100, "parts":5, "step":0, "cold":true, "edit":"shared",
            "folder":"packages/000-shared", "written":1, "shield_mm":40,
            "checks":510, "guests":guests,
            "qpc_100ns":{"save_start":10,"saved":11,"built":13,"packaged":16,
                "loaded":20,"first_offline_answer":25,"verified":31}
        }))
        .unwrap();
        assert_eq!(
            row.validate(0, "shared", None).unwrap(),
            [1, 2, 3, 4, 5, 6, 15]
        );
        row.guests[1].response_sha256 = answer(true);
        assert!(row.validate(0, "shared", None).is_err());
        row.guests[1].response_sha256 = answer(false);
        row.qpc_100ns.loaded = 26;
        assert!(row.validate(0, "shared", None).is_err());
    }
}
