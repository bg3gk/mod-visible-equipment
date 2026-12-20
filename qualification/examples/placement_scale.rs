//! Measure placement rule edits without a running game.
//! Use a fresh directory per configuration. Each round runs a warm no-op build,
//! one local function edit, a shared dependency edit, a change to every rule
//! and a reset. In serve mode send one command per line. Start with `cold`
//! or send `local`, `shared` or `broad` first for a cold build of that edit.
//! Wait for a receipt before sending the next command. Use `quit` to exit.
//! A row ends at the offline Wasm boundary. Match the package and response
//! digests to a live fit observation and its frame separately.

#[path = "placement_scale/project.rs"]
mod project;
#[path = "placement_scale/verify.rs"]
mod verify;

use gatekit_session::{capture::counter_time, drive_path, hold_route};
use project::{Layout, State};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, BufRead, Write},
    path::Path,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

struct Trial {
    layout: Layout,
    state: Option<State>,
    guests: Vec<verify::Guest>,
    step: usize,
}

impl Trial {
    fn run(&mut self, out: &Path, edit: &str) -> Result<()> {
        let mut next = self.state.unwrap_or_default();
        match edit {
            "cold" if self.state.is_none() => (),
            "warm" | "restore" if self.state.is_none() => return Err("no build to reuse".into()),
            "warm" => (),
            "local" => next.local ^= true,
            "shared" => next.shared ^= true,
            "broad" => next.broad ^= true,
            "restore" => next = State::default(),
            _ => return Err("expected warm, local, shared, broad, restore or quit".into()),
        }
        let folder = format!("packages/{:03}-{edit}", self.step);
        let sources = self.layout.changes(self.state.unwrap_or_default(), next);
        let save_start = counter_time()?;
        for (name, text) in &sources {
            gatekit_session::publication::write_private(
                &out.join("project").join(name),
                text.as_bytes(),
            )?;
        }
        let saved = counter_time()?;
        let artifacts = self.layout.build(out)?;
        let built = counter_time()?;
        let mut staged = Vec::new();
        let package_path = |part| out.join(&folder).join(format!("example/scale-{part}"));
        for (part, artifact) in artifacts.iter().enumerate() {
            let reload = self.state.is_none_or(|old| {
                old.shared != next.shared
                    || old.broad != next.broad
                    || (part == 0 && old.local != next.local)
            });
            if artifact.fresh == reload {
                return Err(format!("unexpected Cargo freshness for part {part} on {edit}").into());
            }
            if reload {
                let package = artifact.package(&package_path(part), part)?;
                if self
                    .guests
                    .get(part)
                    .is_some_and(|g| g.package.sha256 == package.sha256)
                {
                    return Err(format!("unchanged package for part {part} on {edit}").into());
                }
                staged.push((part, package));
            }
        }
        let packaged = counter_time()?;
        for (part, package) in staged {
            let guest = verify::Guest::load(package, self.guests.get(part))?;
            if part == self.guests.len() {
                self.guests.push(guest);
            } else {
                self.guests[part] = guest;
            }
        }
        let loaded = counter_time()?;
        let first = self.layout.check(&mut self.guests, next, 1, None)?;
        let checked = counter_time()?;
        // A local edit should pay for one guest. Materialize the unchanged
        // members of the complete package set outside that measured interval.
        for (part, artifact) in artifacts.iter().enumerate() {
            if artifact.fresh
                && artifact.package(&package_path(part), part)?.sha256
                    != self.guests[part].package.sha256
            {
                return Err(format!("unexpected package change in reusable part {part}").into());
            }
        }
        self.layout.check(&mut self.guests, next, 2, None)?;
        for id in 0..self.layout.files {
            self.layout.check(&mut self.guests, next, 1, Some(id))?;
        }
        let guests: Vec<_> = self
            .guests
            .iter()
            .zip(artifacts)
            .zip(first)
            .map(|((guest, artifact), reply)| {
                json!({
                    "id":guest.package.manifest.id, "fresh":artifact.fresh,
                    "package_sha256":guest.package.sha256, "wasm_sha256":guest.sha256,
                    "response_sha256":digest(&reply)
                })
            })
            .collect();
        let verified = counter_time()?;
        let report = json!({
            "step":self.step, "cold":self.state.is_none(), "edit":edit, "folder":folder,
            "files":self.layout.files, "parts":self.layout.parts, "written":sources.len(),
            "shield_mm":if next.enabled(0) {40} else {0},
            "checks":(self.layout.files+2)*self.layout.parts, "guests":guests,
            "qpc_100ns":{
                "save_start":save_start, "saved":saved,"built":built,"packaged":packaged,
                "loaded":loaded,"first_offline_answer":checked,"verified":verified
            }
        });
        println!("{report}");
        io::stdout().flush()?;
        self.step += 1;
        self.state = Some(next);
        Ok(())
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [output, files, mode, rounds] = args.as_slice() else {
        return Err("placement_scale NEW_DIRECTORY 100|200 mono|parts 1..20|serve".into());
    };
    let layout = Layout::new(files, mode)?;
    let count = match rounds.as_str() {
        "serve" => None,
        s => Some(
            s.parse::<usize>()
                .ok()
                .filter(|n| (1..=20).contains(n))
                .ok_or("expected 1..20 or serve")?,
        ),
    };
    let out = drive_path(Path::new(output))?;
    let _parent = hold_route(out.parent().ok_or("missing output parent")?)?;
    fs::create_dir(&out)?;
    let _held = hold_route(&out)?;
    layout.prepare(
        &out,
        Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap(),
    )?;
    let mut trial = Trial {
        layout,
        state: None,
        guests: Vec::new(),
        step: 0,
    };
    if let Some(n) = count {
        trial.run(&out, "cold")?;
        for _ in 0..n {
            for edit in ["warm", "local", "shared", "broad", "restore"] {
                trial.run(&out, edit)?;
            }
        }
    } else {
        for line in io::stdin().lock().lines() {
            let line = line?;
            let edit = line.trim();
            if edit == "quit" {
                break;
            }
            trial.run(&out, edit)?;
        }
    }
    Ok(())
}
