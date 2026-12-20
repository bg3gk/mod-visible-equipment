//! Prepare native Host exchange fixtures without loading plugin code.
//! For a shield test, stage compatible and incompatible candidates.
//! Check the first commit, rejection of the second and restoration of the installed unit.
use gatekit_packages::responder_image;
use gatekit_session::{
    hold_route,
    packages::{self, Package, directory},
    pin, publication, validate_private_handle, validate_tree, write_new,
};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Cursor, Write},
    path::{Path, PathBuf},
    process::Command,
};

fn output(name: &str) -> io::Result<PathBuf> {
    let value = env::var_os(name)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| io::Error::other(format!("Set {name} to a test directory")))?;
    let path = gatekit_session::drive_path(Path::new(&value))?;
    let Some((parent, leaf)) = path.parent().zip(path.file_name().and_then(|n| n.to_str())) else {
        return Err(io::Error::other(format!(
            "Invalid test directory for {name}"
        )));
    };
    directory(parent, leaf)
}

fn run(command: &mut Command) -> io::Result<()> {
    let status = command.status()?;
    if !status.success() {
        return Err(io::Error::other(format!("{command:?} returned {status}")));
    }
    Ok(())
}

const LAMP: &str = "sdk/tests/responder.rs";
const SHIELD: &str = "examples/responder/shield.rs";

struct Compiler<'a> {
    workspace: &'a Path,
    sdk: PathBuf,
    out: &'a Path,
}

fn build<T>(
    workspace: &Path,
    target: &Path,
    task: impl FnOnce(&Compiler<'_>) -> io::Result<T>,
) -> io::Result<T> {
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .current_dir(workspace)
        .env("CARGO_PROFILE_RELEASE_LTO", "true")
        .args([
            "build",
            "--locked",
            "--offline",
            "--release",
            "-p",
            "gatekit-sdk",
        ])
        .arg("--target-dir")
        .arg(target);
    run(&mut cargo)?;
    // MSVC increments the PDB age embedded in a DLL if the previous PDB exists.
    // Keep Cargo's SDK cache but give each link a fresh output directory.
    let out = target.join(publication::unique()?);
    fs::create_dir(&out)?;
    let route = hold_route(&out)?;
    let result = task(&Compiler {
        workspace,
        sdk: target.join("release/libgatekit_sdk.rlib"),
        out: &out,
    });
    drop(route);
    validate_tree(&out, true)?;
    fs::remove_dir_all(out)?;
    result
}

impl Compiler<'_> {
    fn rustc(&self, source: impl AsRef<Path>, name: &str) -> Command {
        let source = source.as_ref();
        let mut rustc = Command::new("rustc");
        rustc
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args(["--edition=2024", "--crate-name", name])
            .arg("--extern")
            .arg(format!("gatekit_sdk={}", self.sdk.display()))
            .args(["-Clink-arg=/Brepro", "-Dwarnings"])
            .arg("--out-dir")
            .arg(self.out)
            .arg(source);
        if matches!(name, "resident" | "provider") {
            rustc.args(["--cfg", name]);
        }
        if source == Path::new(SHIELD) {
            let placement = self.out.join("libve_placement.rlib");
            rustc
                .arg("-L")
                .arg(format!(
                    "dependency={}",
                    self.sdk.parent().unwrap().display()
                ))
                .arg("--extern")
                .arg(format!("ve_placement={}", placement.display()));
        }
        rustc
    }

    fn placement(&self) -> io::Result<()> {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../placement/src/lib.rs");
        run(self.rustc(source, "ve_placement").args([
            "--crate-type=rlib",
            "-Copt-level=s",
            "-Cembed-bitcode=yes",
        ]))
    }

    fn link(&self, source: &str, name: &str) -> io::Result<Vec<u8>> {
        run(self.rustc(source, name).args([
            "--crate-type=cdylib",
            "-Copt-level=s",
            "-Clto=fat",
            "-Cpanic=abort",
        ]))?;
        fs::read(self.out.join(format!("{name}.dll")))
    }

    fn pair(&self, source: &str) -> io::Result<(Vec<u8>, Vec<u8>)> {
        let resident = self.link(source, "resident")?;
        let adjust = self.link(source, "adjust")?;
        let (_, contract) = responder_image(Cursor::new(&resident), true)?;
        if contract.is_empty() || contract != responder_image(Cursor::new(&adjust), false)?.1 {
            return Err(io::Error::other("Responder layouts do not match"));
        }
        Ok((resident, adjust))
    }
}

fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let _route = hold_route(path.parent().unwrap())?;
    if let Err(e) = write_new(path, |file| file.write_all(bytes))
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    let file = pin(path, false)?;
    validate_private_handle(&file, path)?;
    if file.metadata()?.len() != bytes.len() as u64 || fs::read(path)? != bytes {
        return Err(io::Error::other(format!(
            "Conflicting fixture at {}",
            path.display()
        )));
    }
    Ok(())
}

fn package(base: &Path, name: &str, manifest: &[u8], dll: &[u8]) -> io::Result<Package> {
    let folder = directory(base, name)?;
    publish(&folder.join("manifest.toml"), manifest)?;
    publish(&folder.join(format!("{name}.dll")), dll)?;
    packages::verify(&folder)
}

fn staging(root: &Path, branch: &str, id: &str) -> io::Result<PathBuf> {
    id.split('/')
        .try_fold(directory(root, branch)?, |parent, name| {
            directory(&parent, name)
        })
}

fn candidate(root: &Path, id: &str, label: &str, dll: &[u8]) -> io::Result<()> {
    let staging = staging(root, "Reload", id)?;
    let hash = format!("{:x}", Sha256::digest(dll));
    publish(&staging.join(format!("{hash}.dll")), dll)?;
    println!("{label:<8} {hash}");
    Ok(())
}

fn shield(root: &Path, compiler: &Compiler<'_>) -> io::Result<()> {
    compiler.placement()?;
    let (resident, adjust) = compiler.pair(SHIELD)?;
    // A valid SDK unit for a different operation must leave the active offset intact.
    let incompatible = compiler.link(
        compiler.workspace.join(LAMP).to_str().unwrap(),
        "incompatible",
    )?;
    let (_, other) = responder_image(Cursor::new(&incompatible), false)?;
    if other.is_empty() || other == responder_image(Cursor::new(&adjust), false)?.1 {
        return Err(io::Error::other("Expected a different responder contract"));
    }
    let installed = package(
        root,
        "Example_NativeShield",
        include_bytes!("responder/shield.toml"),
        &resident,
    )?;
    if !matches!(installed.manifest.contracts.imports.as_slice(), [import]
        if !import.optional && import.operation == "gwynerva/visible-equipment/placement.adjust")
    {
        return Err(io::Error::other("Expected one required placement import"));
    }
    println!(
        "package  {}\nresident {:x}",
        installed.sha256,
        Sha256::digest(&resident)
    );
    candidate(root, &installed.manifest.id, "adjust", &adjust)?;
    candidate(root, &installed.manifest.id, "incompatible", &incompatible)
}

fn main() -> io::Result<()> {
    let root = output("GATEKIT_SHIELD_RESPONDER")?;
    let _route = hold_route(&root)?;
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.gatekit");
    let exe = env::current_exe()?;
    let target = directory(exe.parent().unwrap(), "shield-build")?;
    let _target = hold_route(&target)?;
    build(&workspace, &target, |compiler| shield(&root, compiler))
}

#[test]
fn native_shield_placement() -> io::Result<()> {
    check_handlers(SHIELD)
}

#[cfg(test)]
fn check_handlers(source: &str) -> io::Result<()> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.gatekit");
    let exe = env::current_exe()?;
    let folder = "shield-test";
    let target = directory(exe.parent().unwrap(), folder)?;
    let _target = hold_route(&target)?;
    build(&workspace, &target, |compiler| {
        compiler.placement()?;
        for name in ["resident", "adjust"] {
            run(compiler
                .rustc(source, name)
                .args(["--test", "-Clto=fat", "-Copt-level=s"]))?;
            run(&mut Command::new(compiler.out.join(format!("{name}.exe"))))?;
        }
        Ok(())
    })
}
