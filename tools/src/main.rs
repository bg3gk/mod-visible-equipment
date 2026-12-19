//! Build a single reproducible package. Never load the DLL to inspect it.
mod validator;

use gatekit_binary::pe::PeFile;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

type Result<T> = gatekit_binary::Result<T>;
type Files = BTreeMap<String, Vec<u8>>;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const DLL: &str = "Gwynerva_VisibleEquipment.dll";
const ROOT: &str = "Gwynerva_VisibleEquipment/";
const TARGET: &str = "x86_64-pc-windows-msvc";

fn output(program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(program).args(args).output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

fn notices() -> Result<String> {
    let tree = output(
        "cargo",
        &[
            "tree",
            "--locked",
            "--offline",
            "--target",
            TARGET,
            "--edges",
            "normal,build",
            "-p",
            "visible-equipment",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ],
    )?;
    let meta: serde_json::Value = serde_json::from_str(&output(
        "cargo",
        &[
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
            "--filter-platform",
            TARGET,
        ],
    )?)?;
    let mut licenses: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut names = BTreeSet::new();
    for dep in meta["packages"]
        .as_array()
        .ok_or("Missing cargo metadata")?
    {
        if dep["source"].is_null() {
            continue;
        }
        let name = format!(
            "{} v{}",
            dep["name"].as_str().ok_or("Missing name")?,
            dep["version"].as_str().ok_or("Missing version")?
        );
        if !tree.lines().any(|line| {
            line == name || line.strip_prefix(&name).is_some_and(|s| s.starts_with(' '))
        }) {
            continue;
        }
        let path = Path::new(dep["manifest_path"].as_str().ok_or("Missing source")?)
            .parent()
            .ok_or("Missing package root")?;
        let mut found = false;
        for f in fs::read_dir(path)? {
            let f = f?;
            let key = f.file_name().to_string_lossy().to_ascii_lowercase();
            if !f.file_type()?.is_file()
                || !["license", "copying", "notice"]
                    .iter()
                    .any(|k| key.starts_with(k))
            {
                continue;
            }
            found |= !key.starts_with("notice");
            let content = fs::read_to_string(f.path())?.replace("\r\n", "\n");
            licenses
                .entry(
                    content
                        .trim()
                        .lines()
                        .map(str::trim_end)
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
                .or_default()
                .insert(name.clone());
        }
        if !found {
            return Err(format!("Missing license text for {name}").into());
        }
        names.insert(format!(
            "{name}    {}",
            dep["license"].as_str().unwrap_or("See text")
        ));
    }
    if names.is_empty() {
        return Err("No dependency notices found".into());
    }
    let mut text = String::from("Visible Equipment for Windows x64\nThird-party notices\n\n");
    for name in names {
        text.push_str(&name);
        text.push('\n');
    }
    for (terms, uses) in licenses {
        text.push_str("\n------------------------------------------------------------\n\n");
        for dep in uses {
            text.push_str(&dep);
            text.push('\n');
        }
        text.push('\n');
        text.push_str(&terms);
        text.push('\n');
    }
    Ok(text)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Variant {
    Player,
    Trace,
    Control,
}

impl Variant {
    fn feature(self) -> Option<&'static str> {
        match self {
            Self::Player => None,
            Self::Trace => Some("fx-trace"),
            Self::Control => Some("no-graphics"),
        }
    }
    fn filename(self) -> String {
        let suffix = self.feature().map_or_else(String::new, |f| format!("-{f}"));
        format!("Gwynerva_VisibleEquipment-{VERSION}{suffix}.zip")
    }
    fn parse(args: &[std::ffi::OsString]) -> Result<(Self, PathBuf)> {
        let directory = |path: &std::ffi::OsString| {
            !path.is_empty() && !path.to_string_lossy().starts_with('-')
        };
        let selected =
            match args {
                [] => (Self::Player, PathBuf::from("dist")),
                [path] if directory(path) => (Self::Player, PathBuf::from(path)),
                [kind, path] if kind == "--fx-trace" && directory(path) => {
                    (Self::Trace, PathBuf::from(path))
                }
                [kind, path] if kind == "--no-graphics" && directory(path) => {
                    (Self::Control, PathBuf::from(path))
                }
                _ => return Err(
                    "Expected [OUTPUT_DIRECTORY] or (--fx-trace | --no-graphics) OUTPUT_DIRECTORY"
                        .into(),
                ),
            };
        Ok(selected)
    }
}

const SDK: &str = "tools/sdk";

fn sdk_inputs(directory: &Path) -> Result<(toml::Table, PathBuf)> {
    let mut manifest = fs::read_to_string(directory.join("Cargo.toml"))?.parse::<toml::Table>()?;
    let entry = manifest
        .get_mut("lib")
        .and_then(toml::Value::as_table_mut)
        .and_then(|lib| lib.remove("path"))
        .ok_or("Missing SDK library path")?;
    let source = directory.join(entry.as_str().ok_or("Invalid SDK library path")?);
    Ok((manifest, source.canonicalize()?))
}

// Cargo hashes absolute paths for crates outside the workspace before
// rustc can remap them. Give the SDK a local identity for this build only.
fn package_sdk(root: &Path) -> Result<PathBuf> {
    let local = root.join(SDK);
    if sdk_inputs(&local)? != sdk_inputs(&root.join("../bg3gk-new/sdk/rust"))? {
        return Err("The packaging manifest must match the installed GateKit SDK".into());
    }
    Ok(local.join("Cargo.toml").canonicalize()?)
}

fn build(variant: Variant) -> Result<PathBuf> {
    let sdk = package_sdk(&env::current_dir()?)?;
    let cargo_home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|h| h.join(".cargo")))
        .ok_or("Missing cargo home")?;
    // The optional rust-src component changes source locations embedded by
    // inlined library functions. Keep rustc's canonical commit-based prefix.
    let sysroot = output("rustc", &["--print", "sysroot"])?;
    let rustc = output("rustc", &["--version", "--verbose"])?;
    let commit = rustc
        .lines()
        .find_map(|line| line.strip_prefix("commit-hash: "))
        .filter(|hash| hash.len() == 40 && hash.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or("Missing compiler revision")?;
    let args = [
        "-C".into(),
        "link-arg=/Brepro".into(),
        format!("--remap-path-prefix={}=cargo", cargo_home.display()),
        format!(
            "--remap-path-prefix={}=visible-equipment",
            env::current_dir()?.display()
        ),
        format!(
            "--remap-path-prefix={}\\lib/rustlib/src/rust=/rustc/{commit}",
            sysroot.trim()
        ),
    ]
    .join("\x1f");
    let mut cargo = Command::new("cargo");
    cargo.args(["--config", &format!(r#"paths=["{SDK}"]"#)]);
    cargo.args([
        "build",
        "--release",
        "--offline",
        "--locked",
        "-p",
        "visible-equipment",
        "--lib",
        "--message-format=json-render-diagnostics",
    ]);
    if let Some(feature) = variant.feature() {
        cargo.args(["--features", feature]);
    }
    let result = cargo
        .env("CARGO_ENCODED_RUSTFLAGS", args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .output()?;
    if !result.status.success() {
        return Err("Client build failed".into());
    }
    let mut compiled_sdk = false;
    for line in String::from_utf8(result.stdout)?.lines() {
        let report: serde_json::Value = serde_json::from_str(line)?;
        if report["reason"] != "compiler-artifact" {
            continue;
        }
        if report["target"]["name"] == "gatekit_sdk" {
            let manifest = report["manifest_path"]
                .as_str()
                .ok_or("Missing SDK manifest")?;
            if Path::new(manifest).canonicalize()? != sdk {
                return Err("Cargo did not use the verified SDK package manifest".into());
            }
            compiled_sdk = true;
        }
        if report["target"]["name"] == "visible_equipment" {
            if !compiled_sdk {
                return Err("Missing SDK artifact".into());
            }
            let expected: Vec<_> = variant.feature().into_iter().collect();
            if report["features"] != serde_json::json!(expected) {
                return Err("Unexpected diagnostic features on client DLL".into());
            }
            for item in report["filenames"].as_array().ok_or("Missing artifacts")? {
                if let Some(dll) = item.as_str().filter(|s| s.ends_with(".dll")) {
                    return Ok(dll.into());
                }
            }
        }
    }
    Err("Missing client DLL".into())
}

fn checked_dll(path: &Path) -> Result<Vec<u8>> {
    let bytes = fs::read(path)?;
    let mut image = PeFile::from_reader(Cursor::new(&bytes))?;
    let exports = image.exports()?;
    let mut actual = BTreeSet::new();
    for symbol in &exports {
        if symbol.forwarded.is_some()
            || symbol.names.len() != 1
            || !actual.insert(symbol.names[0].as_str())
        {
            return Err("Forwarded, unnamed or duplicate VE export".into());
        }
        image.raw_span(u64::from(symbol.rva))?;
    }
    if actual != BTreeSet::from(["GateKitPluginInit"]) {
        return Err(format!("Unexpected DLL exports: {actual:?}").into());
    }
    Ok(bytes)
}

fn add(files: &mut Files, name: String, bytes: Vec<u8>) -> Result<()> {
    if files.contains_key(&name) {
        return Err(format!("Duplicate package input: {name}").into());
    }
    files.insert(name, bytes);
    Ok(())
}

fn collect(base: &Path, dir: &Path, files: &mut Files) -> Result<()> {
    if std::os::windows::fs::MetadataExt::file_attributes(&dir.symlink_metadata()?) & 0x400 != 0 {
        return Err(format!("Redirected package directory {}", dir.display()).into());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let info = path.symlink_metadata()?;
        if std::os::windows::fs::MetadataExt::file_attributes(&info) & 0x400 != 0 {
            return Err(format!("Redirected path {}", path.display()).into());
        }
        if info.is_dir() {
            collect(base, &path, files)?;
        } else if info.is_file() {
            let name = path
                .strip_prefix(base)?
                .to_str()
                .ok_or("Invalid path")?
                .replace('\\', "/");
            add(files, name, fs::read(path)?)?;
        }
    }
    Ok(())
}

fn required() -> BTreeSet<String> {
    let mut names: BTreeSet<String> = [
        DLL,
        "manifest.toml",
        "icon.webp",
        "banner.webp",
        "Notices.txt",
        "BeltRules/README.md",
        "Defaults/settings.toml",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    for (_, tag) in gatekit_i18n::BG3_LANGUAGES {
        names.insert(format!("Locales/{tag}.json"));
    }
    for school in [
        "Abjuration",
        "Conjuration",
        "Divination",
        "Enchantment",
        "Evocation",
        "Illusion",
        "Necromancy",
        "Transmutation",
        "Revivify",
    ] {
        names.insert(format!(
            "Effects/Public/Gwynerva_VisibleEquipment/Assets/Effects/VE_ScrollHalo_{school}.lsfx"
        ));
    }
    for folder in ["Effects", "Materials"] {
        names.insert(format!(
            "Effects/Public/Shared/Content/Assets/Effects/{folder}/[PAK]_VE_ScrollHalo/_merged.lsf"
        ));
    }
    names
}

fn inputs(binary: Vec<u8>) -> Result<Files> {
    let mut files = Files::from([(DLL.to_owned(), binary)]);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let base = &root.join("package");
    collect(base, base, &mut files)?;
    let mut terms = String::new();
    for path in [
        "NOTICE.md",
        "docs/bg3se-license.txt",
        "docs/rust-licenses.txt",
    ] {
        let text = fs::read_to_string(root.join(path))?;
        if text.trim().is_empty() {
            return Err(format!("Missing terms in {path}").into());
        }
        terms.push_str(&text.replace("\r\n", "\n"));
        terms.push_str("\n\n");
    }
    add(&mut files, "Notices.txt".into(), terms.into_bytes())?;
    let source = files
        .get("manifest.toml")
        .ok_or("Missing package manifest")?;
    let manifest: toml::Table = toml::from_str(std::str::from_utf8(source)?)?;
    if manifest.get("version").and_then(toml::Value::as_str) != Some(VERSION)
        || manifest.get("entry").and_then(toml::Value::as_str) != Some(DLL)
    {
        return Err("Package version or DLL does not match the build".into());
    }
    Ok(files)
}

fn package(files: &Files) -> Result<Vec<u8>> {
    let expected = required();
    if !files.keys().eq(expected.iter()) || files.values().any(Vec::is_empty) {
        return Err("Missing, empty or unexpected package file".into());
    }
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::default())
        .unix_permissions(0o644);
    for (name, bytes) in files {
        zip.start_file(format!("{ROOT}{name}"), options)?;
        zip.write_all(bytes)?;
    }
    let bytes = zip.finish()?.into_inner();
    let mut check = ZipArchive::new(Cursor::new(&bytes))?;
    if check.len() != files.len() {
        return Err("ZIP file count mismatch".into());
    }
    for (i, (name, original)) in files.iter().enumerate() {
        let mut file = check.by_index(i)?;
        let mut unpacked = vec![];
        file.read_to_end(&mut unpacked)?;
        if file.name() != format!("{ROOT}{name}") || &unpacked != original {
            return Err(format!("Archive mismatch for {name}").into());
        }
    }
    Ok(bytes)
}

fn verify_staged(path: &Path, validator: &Path) -> io::Result<()> {
    let output = Command::new(validator).arg(path).output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "GateKit rejected this archive: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let verified: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let m = &verified["manifest"];
    if m["id"] != "gwynerva/visible-equipment"
        || m["title"] != "Visible Equipment"
        || m["author"] != "Gwynerva"
        || m["resources"]
            != serde_json::json!({"effects":"Effects","belt_rules":"BeltRules","defaults":"Defaults","locales":"Locales"})
        || verified["recommended_name"] != "Gwynerva_VisibleEquipment"
        || m["version"] != VERSION
        || m["entry"] != DLL
        || !verified["sha256"]
            .as_str()
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(io::Error::other("Unexpected GateKit validation result"));
    }
    println!("Validated content {}", verified["sha256"]);
    Ok(())
}

fn main() -> Result<()> {
    env::set_current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap())?;
    if env::args().nth(1).as_deref() == Some("notices") {
        fs::write("docs/rust-licenses.txt", notices()?)?;
        return Ok(());
    }
    if env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new("pack")) {
        return Err(
            "Usage: cargo run --locked -p ve-tools -- pack [OUTPUT_DIRECTORY] | notices".into(),
        );
    }
    let (variant, directory) = Variant::parse(&env::args_os().skip(2).collect::<Vec<_>>())?;
    if fs::read_to_string("docs/rust-licenses.txt")?.replace("\r\n", "\n") != notices()? {
        return Err("Refresh notices with cargo run --locked -p ve-tools -- notices".into());
    }
    let validator = validator::path()?;
    let dll = checked_dll(&build(variant)?)?;
    println!("{variant:?} DLL {:x}", Sha256::digest(&dll));
    let files = inputs(dll)?;
    let bytes = package(&files)?;
    fs::create_dir_all(&directory)?;
    let destination = directory.join(variant.filename());
    let temp = destination.with_extension("pending.zip");
    let mut stage = fs::File::create_new(&temp)?;
    let result = (|| -> io::Result<()> {
        stage.write_all(&bytes)?;
        stage.sync_all()?;
        drop(stage);
        verify_staged(&temp, &validator)?;
        fs::rename(&temp, &destination)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result?;
    println!("{:x}  {}", Sha256::digest(&bytes), destination.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validator_lookup_is_explicit_or_confined_to_the_sdk() {
        let sdk = Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = sdk.join("gatekit-validate.exe");
        let built = sdk.join("target/release/gatekit-validate.exe");
        let custom = sdk.join("custom.exe");
        assert_eq!(
            validator::select(Some(custom.clone()), sdk, |_| true).unwrap(),
            custom
        );
        assert_eq!(
            validator::select(Some(custom.clone()), sdk, |file| file != custom)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            validator::select(Some("gatekit-validate.exe".into()), sdk, |_| true)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(validator::select(None, sdk, |_| true).unwrap(), root);
        assert_eq!(
            validator::select(None, sdk, |file| file == built).unwrap(),
            built
        );
        assert!(validator::select(None, sdk, |_| false).is_err());
    }

    #[test]
    fn package_build_uses_the_installed_sdk_source_and_settings() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let sdk = package_sdk(root).unwrap();
        assert_eq!(
            sdk,
            root.join("tools/sdk/Cargo.toml").canonicalize().unwrap()
        );
    }

    #[test]
    fn research_archives_are_explicit_and_do_not_replace_player_archives() {
        let output = std::ffi::OsString::from("lab");
        let player = Variant::parse(&[]).unwrap();
        assert_eq!(player, (Variant::Player, PathBuf::from("dist")));
        for variant in [Variant::Trace, Variant::Control] {
            let flag = std::ffi::OsString::from(format!("--{}", variant.feature().unwrap()));
            assert!(Variant::parse(std::slice::from_ref(&flag)).is_err());
            let request = Variant::parse(&[flag, output.clone()]).unwrap();
            assert_eq!(request, (variant, PathBuf::from("lab")));
            assert_ne!(variant.filename(), player.0.filename());
        }
        assert!(Variant::parse(&["--fx-trace".into(), "--no-graphics".into()]).is_err());
        assert!(Variant::parse(&["--fx-trace".into(), "--no-graphics".into(), output]).is_err());
    }
    #[test]
    fn one_root_with_all_resources_and_no_installers() {
        assert_eq!(ROOT, "Gwynerva_VisibleEquipment/");
        assert_eq!(DLL, "Gwynerva_VisibleEquipment.dll");
        let assets = inputs(vec![1]).unwrap();
        for name in ["icon.webp", "banner.webp"] {
            assert_eq!(
                image::guess_format(&assets[name]).unwrap(),
                image::ImageFormat::WebP,
                "{name}"
            );
        }
        let archive = package(&assets).unwrap();
        assert_eq!(archive, package(&assets).unwrap());
        for name in [
            "GateKit.dll",
            "bin/version.dll",
            "VisibleEquipment.UI.exe",
            "VisibleEquipment/manifest.toml",
        ] {
            let mut invalid = assets.clone();
            invalid.insert(name.to_owned(), vec![1]);
            assert!(package(&invalid).is_err());
        }
        for name in required() {
            let mut invalid = assets.clone();
            invalid.remove(&name);
            assert!(package(&invalid).is_err());
        }
    }
    #[test]
    fn file_collection_cannot_replace_the_verified_dll() {
        let mut files = Files::from([(DLL.to_owned(), vec![1])]);
        assert!(add(&mut files, DLL.to_owned(), vec![2]).is_err());
        assert_eq!(files[DLL], [1]);
    }
    #[test]
    fn reject_non_dll_without_loading_any_code() {
        assert!(checked_dll(Path::new("Cargo.toml")).is_err());
    }
}
