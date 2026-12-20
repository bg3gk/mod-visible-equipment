use super::Result;
use gatekit_session::packages::{Package, verify};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Default)]
pub(super) struct State {
    pub local: bool,
    pub shared: bool,
    pub broad: bool,
}

impl State {
    pub fn enabled(self, id: usize) -> bool {
        (id % 2 == 1) ^ (self.local && id == 0) ^ self.shared ^ self.broad
    }
}

pub(super) struct Layout {
    pub files: usize,
    pub parts: usize,
}

impl Layout {
    pub fn new(files: &str, mode: &str) -> Result<Self> {
        let files = match files {
            "100" => 100,
            "200" => 200,
            _ => return Err("expected 100 or 200".into()),
        };
        let parts = match mode {
            "mono" => 1,
            "parts" => 5,
            _ => return Err("expected mono or parts".into()),
        };
        Ok(Self { files, parts })
    }

    // Count the shared crate and every guest root toward the requested source
    // size. Keep the number of reachable rules identical in both layouts.
    fn sources(&self, state: State) -> BTreeMap<String, String> {
        let mut files = BTreeMap::new();
        files.insert(
            "policy/lib.rs".into(),
            format!(
                r#"#![no_std]
pub fn enabled(selected: bool) -> bool {{ selected ^ {} }}

pub fn rule(owner: &[u8; 36]) -> usize {{
    let Some(suffix) = owner.strip_prefix(b"00000000-0000-4000-8000-000000000") else {{ return 0 }};
    if !suffix.iter().all(u8::is_ascii_digit) {{ return 0 }}
    let n = suffix.iter().fold(0usize, |v, &d| v * 10 + usize::from(d - b'0'));
    if n < {} {{ n }} else {{ 0 }}
}}
"#,
                state.shared, self.files
            ),
        );
        let per_guest = self.files / self.parts;
        for part in 0..self.parts {
            let modules = per_guest - 1 - usize::from(part == 0);
            let mut root = String::from(
                "#![no_std]\nuse ve_placement::placement;\nuse placement::Correction;\n",
            );
            for i in 0..modules {
                root.push_str(&format!("mod rules{i};\n"));
            }
            root.push_str("fn adjust(mount: placement::Placement) -> Correction {\n    if mount.slot != 1 { return Correction::SKIP }\n    match policy::rule(&mount.owner) {\n");
            for index in 0..per_guest {
                let id = part * per_guest + index;
                let name = format!("rules{}", index % modules);
                root.push_str(&format!("        {id} => {name}::rule_{id}(),\n"));
                let module = files
                    .entry(format!("part{part}/{name}.rs"))
                    .or_insert_with(|| "use ve_placement::placement::Correction;\n".into());
                let selected = (id % 2 == 1) ^ state.broad ^ (state.local && id == 0);
                let mm = 40 - id % 40;
                module.push_str(&format!(
                    r#"
pub fn rule_{id}() -> Correction {{
    if !policy::enabled({selected}) {{ return Correction::SKIP }}
    Correction {{ apply: 1, offset: [0., 0., {mm}.0 / 1000.], ..Correction::SKIP }}
}}
"#
                ));
            }
            root.push_str("        _ => Correction::SKIP,\n    }\n}\ngatekit_sdk::wasm_handler!(placement, adjust);\ngatekit_sdk::wasm_guest!();\n");
            files.insert(format!("part{part}/lib.rs"), root);
        }
        files
    }

    pub fn changes(&self, from: State, to: State) -> BTreeMap<String, String> {
        let mut next = self.sources(to);
        let prior = self.sources(from);
        next.retain(|name, content| prior[name] != *content);
        next
    }

    pub fn prepare(&self, out: &Path, ve: &Path) -> Result<()> {
        let sdk = ve.join(".gatekit/sdk/rust");
        let placement = ve.join("placement");
        for root in [&sdk, &placement] {
            fs::metadata(root.join("Cargo.toml"))?;
        }
        let dir = out.join("project");
        fs::create_dir(&dir)?;
        fs::create_dir(dir.join("policy"))?;
        fs::write(dir.join("policy/Cargo.toml"), manifest("policy", "rlib"))?;
        let mut members = vec!["policy".to_owned()];
        for part in 0..self.parts {
            let name = format!("part{part}");
            let root = dir.join(&name);
            fs::create_dir(&root)?;
            let mut cargo = manifest(&format!("scale_{part}"), "cdylib");
            cargo.push_str(&format!(
                r#"
[dependencies]
policy = {{ path = "../policy" }}
gatekit-sdk = {{ path = {} }}
ve-placement = {{ path = {} }}
"#,
                serde_json::to_string(&sdk)?,
                serde_json::to_string(&placement)?
            ));
            fs::write(root.join("Cargo.toml"), cargo)?;
            members.push(name);
        }
        fs::write(
            dir.join("Cargo.toml"),
            format!(
                r#"[workspace]
members = {}
resolver = "3"

[profile.dev]
panic = "abort"
debug = 0
incremental = true
"#,
                serde_json::to_string(&members)?
            ),
        )?;
        for (name, text) in self.sources(State::default()) {
            fs::write(dir.join(name), text)?;
        }
        if !cargo(out)
            .args(["generate-lockfile", "--offline"])
            .status()?
            .success()
        {
            return Err("could not lock the generated workspace".into());
        }
        Ok(())
    }

    pub fn build(&self, out: &Path) -> Result<Vec<Artifact>> {
        let output = cargo(out)
            .args([
                "build",
                "--locked",
                "--offline",
                "--workspace",
                "--jobs",
                "2",
                "--target",
                "wasm32-unknown-unknown",
                "--message-format=json-render-diagnostics",
            ])
            .stderr(Stdio::inherit())
            .output()?;
        if !output.status.success() {
            return Err(format!("guest build failed ({})", output.status).into());
        }
        let mut modules = BTreeMap::new();
        for line in std::str::from_utf8(&output.stdout)?.lines() {
            let msg: Value = serde_json::from_str(line)?;
            if msg["reason"] != "compiler-artifact" || msg["target"]["crate_types"][0] != "cdylib" {
                continue;
            }
            let name = msg["target"]["name"]
                .as_str()
                .ok_or("missing guest name")?
                .to_string();
            let path = msg["filenames"]
                .as_array()
                .ok_or("missing guest filenames")?
                .iter()
                .filter_map(Value::as_str)
                .find(|path| path.ends_with(".wasm"))
                .ok_or("missing Wasm entry")?;
            let fresh = msg["fresh"].as_bool().ok_or("missing Cargo freshness")?;
            if modules
                .insert(
                    name,
                    Artifact {
                        path: PathBuf::from(path),
                        fresh,
                    },
                )
                .is_some()
            {
                return Err("ambiguous guest artifact".into());
            }
        }
        (0..self.parts)
            .map(|part| {
                modules
                    .remove(&format!("scale_{part}"))
                    .ok_or_else(|| format!("missing guest {part}").into())
            })
            .collect()
    }
}

fn manifest(name: &str, kind: &str) -> String {
    format!(
        r#"[package]
name = "{name}"
edition = "2024"
version = "1.0.0"
publish = false

[lib]
path = "lib.rs"
crate-type = ["{kind}"]
"#
    )
}

fn cargo(out: &Path) -> Command {
    let mut cmd = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.current_dir(out.join("project"))
        .env("CARGO_TARGET_DIR", out.join("build"))
        .env("CARGO_INCREMENTAL", "1")
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .env("CARGO_PROFILE_DEV_OPT_LEVEL", "0")
        .env("CARGO_PROFILE_DEV_INCREMENTAL", "true");
    cmd
}

pub(super) struct Artifact {
    path: PathBuf,
    pub fresh: bool,
}

impl Artifact {
    pub fn package(&self, path: &Path, part: usize) -> Result<Package> {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::create_dir(path)?;
        let entry = format!("Example_Scale{part}.wasm");
        fs::copy(&self.path, path.join(&entry))?;
        fs::write(
            path.join("manifest.toml"),
            format!(
                r#"manifest_version = 1
id = "example/scale-{part}"
title = "Shield placement {part}"
author = "GateKit"
description = "Measure shield placement changes during development."
version = "1.0.0"
api = 2
schema = 1
side = "client"
entry = "{entry}"
"#
            ),
        )?;
        Ok(verify(path)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_touch_only_their_own_sources() {
        for n in ["100", "200"] {
            for mode in ["mono", "parts"] {
                let layout = Layout::new(n, mode).unwrap();
                let start = State::default();
                let sources = layout.sources(start);
                assert_eq!(sources.len(), layout.files);
                assert_eq!(
                    sources
                        .values()
                        .map(|s| s.matches("pub fn rule_").count())
                        .sum::<usize>(),
                    layout.files
                );
                for (name, source) in &sources {
                    syn::parse_file(source).unwrap_or_else(|e| panic!("{name} {e}"));
                }
                let changed = |state| layout.changes(start, state);
                assert!(changed(start).is_empty());
                let local = changed(State {
                    local: true,
                    ..start
                });
                assert_eq!(local.len(), 1);
                assert!(local.contains_key("part0/rules0.rs"));
                let shared = changed(State {
                    shared: true,
                    ..start
                });
                assert_eq!(shared.len(), 1);
                assert!(shared.contains_key("policy/lib.rs"));
                let broad = changed(State {
                    broad: true,
                    ..start
                });
                assert_eq!(broad.len(), layout.files - layout.parts - 1);
                assert!(broad.keys().all(|name| name.contains("/rules")));
            }
        }
    }
}
