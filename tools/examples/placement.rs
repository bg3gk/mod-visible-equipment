//! Build a standalone Wasm contributor and validate its package without a
//! running game. Optional diagnostic variants live in separate directories.

use serde_json::Value;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const POSITION: &str = include_str!("../../examples/weapon-position/gatekit.toml");
const SHIELD: &str = include_str!("../../examples/weapon-position/fixtures/shield/gatekit.toml");
const USAGE: &str = "Usage: placement NEW_DIRECTORY [--checks]
Build and validate a Weapon Position package. Use --checks for recovery and shield probes.
Make gatekit available on PATH.";

fn build(checks: bool) -> io::Result<BTreeMap<String, PathBuf>> {
    let mut cargo = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cargo.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/weapon-position"));
    cargo.args([
        "build",
        "--release",
        "--locked",
        "--offline",
        "--lib",
        "--target",
        "wasm32-unknown-unknown",
        "--message-format=json-render-diagnostics",
    ]);
    if checks {
        cargo.arg("--examples");
    }
    let output = cargo.stderr(Stdio::inherit()).output()?;
    if !output.status.success() {
        return Err(io::Error::other("Cannot compile the placement contributor"));
    }
    let mut modules = BTreeMap::new();
    for line in output
        .stdout
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
    {
        let row: Value = serde_json::from_slice(line)?;
        if row["reason"] != "compiler-artifact" || row["target"]["crate_types"][0] != "cdylib" {
            continue;
        }
        let name = row["target"]["name"]
            .as_str()
            .ok_or_else(|| io::Error::other("Unnamed artifact"))?;
        let path = row["filenames"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find(|s| s.ends_with(".wasm"))
            .ok_or_else(|| io::Error::other("Missing Wasm output"))?;
        if modules
            .insert(name.to_owned(), PathBuf::from(path))
            .is_some()
        {
            return Err(io::Error::other(format!("Duplicate Cargo artifact {name}")));
        }
    }
    Ok(modules)
}

fn entry(source: &str) -> io::Result<(String, String)> {
    let table = source.parse::<toml::Table>().map_err(io::Error::other)?;
    let table = table
        .get("package")
        .and_then(toml::Value::as_table)
        .ok_or_else(|| io::Error::other("Missing package table"))?;
    let name = table
        .get("entry")
        .and_then(toml::Value::as_str)
        .and_then(|s| s.strip_suffix(".wasm"))
        .filter(|name| {
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("Expected a local Wasm entry filename"))?;
    Ok((name, toml::to_string(table).map_err(io::Error::other)?))
}

fn import(report: &Value) -> io::Result<(&str, u64)> {
    let rows = report["manifest"]["contracts"]["imports"]
        .as_array()
        .ok_or_else(|| io::Error::other("No import report"))?;
    if let [row] = rows.as_slice()
        && row["optional"] == false
        && let Some(name) = row["operation"].as_str()
        && let Some(generation) = row["generation"].as_u64()
    {
        return Ok((name, generation));
    }
    Err(io::Error::other("Expected one required operation"))
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let (folder, checks) = match args.as_slice() {
        [arg] if arg == "--help" || arg == "-h" => {
            println!("{USAGE}");
            return Ok(());
        }
        [folder] if !folder.to_string_lossy().starts_with('-') => (folder, false),
        [folder, flag] if !folder.to_string_lossy().starts_with('-') && flag == "--checks" => {
            (folder, true)
        }
        _ => return Err(io::Error::other(USAGE)),
    };
    let folder = Path::new(folder);
    if folder.try_exists()? {
        return Err(io::Error::other(
            "Choose a new directory. Existing outputs are never replaced.",
        ));
    }
    let validator = "gatekit.exe";
    let modules = build(checks)?;
    let mut packages = vec![(
        "weapon_position",
        if checks { "base" } else { "" },
        POSITION,
    )];
    if checks {
        packages.extend([
            ("shield-neutral", "control", POSITION),
            ("short-reply", "short-reply", POSITION),
            ("changed-import", "changed-import", POSITION),
            ("fault", "fault", POSITION),
            ("exhaust", "exhaust", POSITION),
            ("shield-neutral", "neutral", SHIELD),
            ("shield-offset", "offset", SHIELD),
        ]);
    }
    fs::create_dir(folder)?;
    let mut base = None;
    for (target, stage, source) in packages {
        let module = modules
            .get(target)
            .ok_or_else(|| io::Error::other(format!("Missing {target}")))?;
        let (name, manifest) = entry(source)?;
        let parent = folder.join(stage);
        if !stage.is_empty() {
            fs::create_dir(&parent)?;
        }
        let package = if checks && source == POSITION {
            let reload = parent.join("Reload");
            fs::create_dir(&reload)?;
            let publisher = reload.join("example");
            fs::create_dir(&publisher)?;
            publisher.join("weapon-position")
        } else {
            parent.join(&name)
        };
        fs::create_dir(&package)?;
        fs::File::create_new(package.join("manifest.toml"))?.write_all(manifest.as_bytes())?;
        fs::File::create_new(package.join(format!("{name}.wasm")))?
            .write_all(&fs::read(module)?)?;
        let output = Command::new(validator)
            .args(["validate", "--json"])
            .arg(&package)
            .stderr(Stdio::inherit())
            .output()
            .map_err(|e| io::Error::new(e.kind(), format!("Cannot run {validator:?}: {e}")))?;
        if !output.status.success() {
            return Err(io::Error::other(format!("Validation failed for {target}")));
        }
        let report: Value = serde_json::from_slice(&output.stdout)?;
        let (name, generation) = import(&report)?;
        let operation = format!("{name}@{generation}");
        let changed = base.get_or_insert_with(|| operation.clone()) != &operation;
        if changed != (target == "changed-import") {
            return Err(io::Error::other(format!(
                "Unexpected operation for {target}"
            )));
        }
        let digest = report["sha256"]
            .as_str()
            .ok_or_else(|| io::Error::other("Missing package digest"))?;
        println!("{} {operation} {digest}", package.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_package_directory_comes_from_one_local_entry() {
        assert_eq!(entry(POSITION).unwrap().0, "Example_WeaponPosition");
        assert_eq!(entry(SHIELD).unwrap().0, "Example_ShieldProbe");
        for invalid in ["../other.wasm", "C:other.wasm", "guest.dll", ".wasm"] {
            assert!(entry(&format!("[package]\nentry = '{invalid}'")).is_err());
        }
    }

    #[test]
    fn optional_or_extra_imports_change_the_experiment() {
        let row = json!({"operation":"provider/fit/adjust","generation":1,"optional":false});
        let mut report = json!({"manifest":{"contracts":{"imports":[row]}}});
        assert_eq!(import(&report).unwrap(), ("provider/fit/adjust", 1));
        report["manifest"]["contracts"]["imports"][0]["optional"] = true.into();
        assert!(import(&report).is_err());
        report["manifest"]["contracts"]["imports"] = json!([row, row]);
        assert!(import(&report).is_err());
    }
}
